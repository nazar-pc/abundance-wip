//! GPU time of each dispatch and time spent on the host, averaged over all records

use parking_lot::Mutex;
use std::time::{Duration, Instant};
use triomphe::Arc;
use wgpu::{
    Buffer, BufferAddress, BufferDescriptor, BufferUsages, CommandEncoder, ComputePass, Device,
    Features, MapMode, QUERY_SIZE, QuerySet, QuerySetDescriptor, QueryType, Queue,
};

pub(super) const FEATURES: Features = Features::TIMESTAMP_QUERY
    .union(Features::TIMESTAMP_QUERY_INSIDE_PASSES)
    .union(Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);

const DISPATCHES: [&str; 17] = [
    "compute_f1",
    "sort_buckets (table 1)",
    "find_matches_and_compute_f2",
    "sort_buckets (table 2)",
    "find_matches_and_compute_f3",
    "sort_buckets (table 3)",
    "find_matches_and_compute_f4",
    "sort_buckets (table 4)",
    "find_matches_and_compute_f5",
    "sort_buckets (table 5)",
    "find_matches_and_compute_f6",
    "sort_buckets (table 6)",
    "find_matches_and_compute_f7",
    "mark_found_proofs",
    "select_proof_targets",
    "find_proofs",
    "hash_proofs",
];
/// Before the first dispatch, after each of them and after copying hashes to the host
const NUM_TIMESTAMPS: usize = DISPATCHES.len() + 2;

#[derive(Debug, Default)]
pub(super) struct Timings {
    records: u32,
    /// Nanoseconds
    dispatches: [f64; DISPATCHES.len()],
    /// Nanoseconds
    copy: f64,
    pub(super) erasure_coding: Duration,
    pub(super) create_proofs: Duration,
    pub(super) encode_record: Duration,
}

impl Timings {
    pub(super) fn print(&self) {
        if self.records == 0 {
            return;
        }

        let records = f64::from(self.records);
        let gpu_total = self.dispatches.iter().sum::<f64>();
        let row = |name: &str, nanoseconds: f64| {
            println!(
                "{name:<30} {:>9.3} ms {:>6.1}%",
                nanoseconds / records / 1e6,
                nanoseconds / gpu_total * 100.0
            );
        };
        let sum = |prefix: &str| {
            DISPATCHES
                .iter()
                .zip(self.dispatches)
                .filter(|(name, _)| name.starts_with(prefix))
                .map(|(_, nanoseconds)| nanoseconds)
                .sum::<f64>()
        };

        println!("\nAverage per record over {} records:", self.records);
        for (name, nanoseconds) in DISPATCHES.iter().zip(self.dispatches) {
            row(name, nanoseconds);
        }
        println!("---");
        row("all sort_buckets", sum("sort_buckets"));
        row("all find_matches_and_compute", sum("find_matches"));
        row("GPU total", gpu_total);
        row("copy hashes to host", self.copy);
        println!("--- host, % of GPU total");
        row("create_proofs()", self.create_proofs.as_nanos() as f64);
        row(
            "create_proofs() - GPU - copy",
            self.create_proofs.as_nanos() as f64 - gpu_total - self.copy,
        );
        row("erasure coding", self.erasure_coding.as_nanos() as f64);
        row("encode_record()", self.encode_record.as_nanos() as f64);
    }
}

pub(super) fn timed<R>(run: impl FnOnce() -> R) -> (R, Duration) {
    let start = Instant::now();
    let result = run();
    (result, start.elapsed())
}

pub(super) struct GpuTimer {
    query_set: QuerySet,
    resolve_buffer: Buffer,
    host_buffer: Buffer,
    period: f32,
    next_index: u32,
}

impl GpuTimer {
    pub(super) fn new(device: &Device, queue: &Queue) -> Self {
        let size = NUM_TIMESTAMPS as BufferAddress * BufferAddress::from(QUERY_SIZE);

        Self {
            query_set: device.create_query_set(&QuerySetDescriptor {
                label: Some("timings"),
                ty: QueryType::Timestamp,
                count: NUM_TIMESTAMPS as u32,
            }),
            resolve_buffer: device.create_buffer(&BufferDescriptor {
                label: Some("timings_resolve"),
                size,
                usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            host_buffer: device.create_buffer(&BufferDescriptor {
                label: Some("timings_host"),
                size,
                usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            period: queue.get_timestamp_period(),
            next_index: 0,
        }
    }

    /// Must be called before the first dispatch and after each of them
    pub(super) fn write(&mut self, compute_pass: &mut ComputePass<'_>) {
        compute_pass.write_timestamp(&self.query_set, self.next_index);
        self.next_index += 1;
    }

    /// Must be called after copying `proofs_gpu` into `proofs_host`
    pub(super) fn finish(
        &mut self,
        encoder: &mut CommandEncoder,
        found_proofs_gpu: &Buffer,
        proof_hashes_host: &Buffer,
    ) {
        // RADV doesn't wait for the copy to finish before writing a timestamp, but it does before
        // the next write into the same buffer. This copies the same data again.
        encoder.copy_buffer_to_buffer(found_proofs_gpu, 0, proof_hashes_host, 0, 4);
        encoder.write_timestamp(&self.query_set, self.next_index);
        self.next_index += 1;

        assert_eq!(self.next_index as usize, NUM_TIMESTAMPS);
        self.next_index = 0;

        encoder.resolve_query_set(
            &self.query_set,
            0..NUM_TIMESTAMPS as u32,
            &self.resolve_buffer,
            0,
        );
        encoder.copy_buffer_to_buffer(
            &self.resolve_buffer,
            0,
            &self.host_buffer,
            0,
            self.host_buffer.size(),
        );
        encoder.map_buffer_on_submit(&self.host_buffer, MapMode::Read, .., |result| {
            result.expect("Failed to map timings");
        });
    }

    /// Must be called once the submission is complete
    pub(super) fn collect(&self, timings: &Arc<Mutex<Timings>>) {
        {
            let bytes = self
                .host_buffer
                .get_mapped_range(..)
                .expect("Mapped once the submission is complete; qed");
            let (timestamps, _) = bytes.as_chunks::<{ size_of::<u64>() }>();

            let mut timings = timings.lock();
            timings.records += 1;
            let timings = &mut *timings;
            for (nanoseconds, [start, end]) in timings
                .dispatches
                .iter_mut()
                .chain([&mut timings.copy])
                .zip(timestamps.array_windows())
            {
                let ticks = u64::from_le_bytes(*end).saturating_sub(u64::from_le_bytes(*start));
                *nanoseconds += ticks as f64 * f64::from(self.period);
            }
        }
        self.host_buffer.unmap();
    }
}
