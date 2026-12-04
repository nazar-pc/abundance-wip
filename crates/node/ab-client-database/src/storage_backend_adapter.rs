mod log;
pub(crate) mod storage_item;
#[cfg(test)]
mod tests;

use crate::page_group::next_page_group::StorageItemNextPageGroup;
use crate::page_group::page_group_header::{DatabaseParameters, PageGroupHeaderPrefix};
use crate::page_group::permanent::StorageItemPermanent;
use crate::page_group::temporary::StorageItemTemporary;
use crate::page_group::temporary::commit::StorageItemTemporaryCommit;
use crate::page_group::temporary::page_group_header::BaseBlockPageOffset;
use crate::storage_backend::{
    ClientDatabaseStorageBackend, OwnedPages, SharedPages, StorageBackendError,
};
use crate::storage_backend_adapter::log::{
    LogEnd, LogStream, first_page_group_header, read_page_group_headers,
};
use crate::storage_backend_adapter::storage_item::{
    SessionValue, StorageItem, StorageItemContainer, StorageItemLayout, StorageItemLink,
    UniqueStorageItem,
};
use crate::{
    ClientDatabaseError, ClientDatabaseFormatError, ClientDatabaseFormatOptions, DatabaseId,
    PageGroupSizeError,
};
use ab_aligned_buffer::AllocationError;
use ab_io_type::trivial_type::TrivialType;
use enum_map::{EnumMap, enum_map};
use futures::FutureExt;
use futures::channel::oneshot;
use rand::TryRng;
use rand::rngs::SysRng;
use std::collections::VecDeque;
use std::task::Poll;
use std::{future, io, iter};
use tracing::{debug, error, warn};

/// Current database version
const DATABASE_VERSION: u8 = 0;
/// Each page group at minimum has a header and a next page group entry
const NUM_PAGE_GROUP_OVERHEAD_PAGES: u32 = 2;

#[derive(Debug, Copy, Clone, Eq, PartialEq, TrivialType, enum_map::Enum)]
#[repr(u8)]
pub(crate) enum PageGroupKind {
    /// These pages are stored permanently and are never freed
    Permanent = 0,
    /// These pages are temporary and are freed over time as blocks become buried deeper in
    /// blockchain history
    Temporary = 1,
}

impl PageGroupKind {
    /// Index of the page group the log of this kind starts in
    const fn first_page_group_index(self) -> u32 {
        match self {
            Self::Permanent => 0,
            Self::Temporary => 1,
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) struct WriteLocation {
    pub(crate) page_offset: u32,
    pub(crate) num_pages: u32,
}

#[derive(Debug)]
enum WriteBufferEntry {
    /// Buffer that can be reused for the next write
    Free(OwnedPages),
    /// Write was submitted to the storage backend, but its result was not observed yet.
    ///
    /// Reads of the storage item are served from memory since the write may not have reached the
    /// storage backend yet.
    ///
    /// An entry stays occupied after its write failed or was aborted, since no further writes are
    /// allowed and its pages may not be in the storage backend.
    Occupied {
        /// Location of the storage item
        location: WriteLocation,
        /// Pages of the storage item
        item_pages: SharedPages,
        receiver: oneshot::Receiver<(Result<(), StorageBackendError>, SharedPages)>,
    },
}

#[derive(Debug)]
pub(crate) struct StorageItemHandlerArg<SI> {
    pub(crate) storage_item: SI,
    pub(crate) page_offset: u32,
    pub(crate) num_pages: u32,
}

/// Permanent or temporary storage item replayed by [`StorageBackendAdapter::open()`]
#[derive(Debug)]
pub(crate) enum ReplayedStorageItem {
    /// Replay starts from scratch, everything replayed before is discarded.
    ///
    /// With `has_base_block`, blocks in front of the base block are not replayed, so the first
    /// block replayed is the base block, otherwise it is the first block of the temporary log.
    Start {
        has_base_block: bool,
    },
    Permanent(StorageItemHandlerArg<StorageItemPermanent>),
    Temporary(StorageItemHandlerArg<StorageItemTemporary>),
}

#[derive(Debug)]
pub(crate) struct StorageBackendAdapter<StorageBackend> {
    database_parameters: DatabaseParameters,
    storage_backend: StorageBackend,
    /// Entries are reused in the order they were occupied, from front to back, see
    /// [`Self::take_write_buffer_entry()`]
    write_buffer: VecDeque<WriteBufferEntry>,
    log_ends: EnumMap<PageGroupKind, LogEnd>,
    /// Indices of temporary page groups of the log, from the one it starts in to the one it ends
    /// in, which is where the next temporary storage item is written
    temporary_page_groups: VecDeque<u32>,
    /// Base block recorded in the header of the next temporary page group, which frees temporary
    /// page groups in front of the page group of the base block
    base_block_page_offset: BaseBlockPageOffset,
    /// Indices of free page groups.
    ///
    /// Newly freed page groups are added to the back, the oldest freed page groups are pulled from
    /// the front, so freed data stays intact as long as possible. [`Self::open()`] puts page
    /// groups without a temporary header of the database first in index order, then the rest in
    /// the order of the sequence numbers of their headers.
    ///
    /// Sequence numbers are only exact within one run of the log: temporary headers with a
    /// sequence number at or above the next sequence number of the temporary log are left from a
    /// tail of the log that was cut off after a crash, their data is junk, so their page groups go
    /// first too.
    free_page_groups: VecDeque<u32>,
    /// Link to the permanent storage item whose commit is not submitted yet
    pending_commit: Option<StorageItemLink>,
    /// Link to the permanent storage item whose commit is the last one submitted,
    /// [`StorageItemLink::NONE`] if there is none
    last_committed_link: StorageItemLink,
    /// Session value of storage items written after [`Self::open()`]
    session_value: SessionValue,
    had_write_failure: bool,
}

/// Check that a page group of `page_group_size` pages has space for a storage item next to its
/// header and next page group entry, and fits into a storage backend of `num_pages` pages.
///
/// A whole page group must also fit into a buffer, which is necessary for reading it.
#[cfg_attr(
    target_pointer_width = "64",
    expect(
        clippy::absurd_extreme_comparisons,
        reason = "Max capacity is only lower than `u32::MAX` on 32-bit platforms"
    )
)]
fn check_page_group_size(page_group_size: u32, num_pages: u32) -> Result<(), PageGroupSizeError> {
    // TODO: Check that the largest storage item fits into a page group and that the storage
    //  backend fits the upper bound of the database size, once both follow from chain
    //  parameters
    if page_group_size <= NUM_PAGE_GROUP_OVERHEAD_PAGES {
        return Err(PageGroupSizeError::TooSmall { page_group_size });
    }
    if page_group_size > num_pages {
        return Err(PageGroupSizeError::TooLarge {
            page_group_size,
            num_pages,
        });
    }
    if page_group_size
        .checked_mul(OwnedPages::ALIGN)
        .is_none_or(|capacity| capacity > OwnedPages::MAX_CAPACITY)
    {
        return Err(PageGroupSizeError::ExceedsBufferCapacity { page_group_size });
    }

    Ok(())
}

/// Reclaim the buffer of `pages` for further reads.
///
/// Storage items are not supposed to keep references to the pages they were read from beyond
/// the storage item handler, but if they do, the next read allocates a new buffer.
fn reclaim_buffer(pages: SharedPages) -> OwnedPages {
    pages.try_into_owned().unwrap_or_else(|_pages| {
        debug!("Pages are still referenced, the next read allocates a new buffer");

        OwnedPages::EMPTY
    })
}

/// Logs replayed by [`replay_logs()`]
struct ReplayedLogs<'a, StorageBackend> {
    permanent_log_stream: LogStream<'a, StorageBackend, StorageItemPermanent>,
    temporary_log_stream: LogStream<'a, StorageBackend, StorageItemTemporary>,
    /// Link to the last committed permanent storage item, [`StorageItemLink::NONE`] if there is
    /// none
    last_committed_link: StorageItemLink,
}

/// Replay permanent storage items up to the one `committed_link` links to (none for
/// [`StorageItemLink::NONE`]), then storage items of both logs in the order they were written in,
/// with each commit in the temporary log taking the next permanent storage item. Blocks in front of
/// the base block at `base_block_page_offset`, which is in the page group the temporary log starts
/// in, are skipped.
///
/// Returns `None` if the permanent log ends before `committed_link`, or if the temporary log ends
/// before the base block or doesn't have a block exactly there.
async fn replay_logs<'a, StorageBackend, StorageItemHandler>(
    mut permanent_log_stream: LogStream<'a, StorageBackend, StorageItemPermanent>,
    mut temporary_log_stream: LogStream<'a, StorageBackend, StorageItemTemporary>,
    committed_link: StorageItemLink,
    base_block_page_offset: BaseBlockPageOffset,
    storage_item_handler: &mut StorageItemHandler,
) -> Result<Option<ReplayedLogs<'a, StorageBackend>>, ClientDatabaseError>
where
    StorageBackend: ClientDatabaseStorageBackend,
    StorageItemHandler: FnMut(ReplayedStorageItem) -> Result<(), ClientDatabaseError>,
{
    if committed_link != StorageItemLink::NONE {
        loop {
            let Some((permanent_arg, permanent_link)) = permanent_log_stream.next().await? else {
                return Ok(None);
            };
            storage_item_handler(ReplayedStorageItem::Permanent(permanent_arg))?;
            if permanent_link == committed_link {
                break;
            }
        }
    }
    let mut last_committed_link = committed_link;

    let start_page_offset = temporary_log_stream.first_page_offset();
    let mut maybe_base_block_page_offset = base_block_page_offset.page_offset();
    while let Some((arg, _link)) = temporary_log_stream.next().await? {
        if let Some(base_block_page_offset) = maybe_base_block_page_offset {
            let is_block = matches!(arg.storage_item, StorageItemTemporary::Block(_));
            if arg.page_offset == base_block_page_offset && is_block {
                maybe_base_block_page_offset = None;
            } else if (start_page_offset..base_block_page_offset).contains(&arg.page_offset) {
                if is_block {
                    continue;
                }
            } else {
                return Ok(None);
            }
        }

        let StorageItemTemporary::Commit(StorageItemTemporaryCommit { link }) = arg.storage_item
        else {
            storage_item_handler(ReplayedStorageItem::Temporary(arg))?;
            continue;
        };

        if let Some((permanent_arg, permanent_link)) = permanent_log_stream.next().await?
            && permanent_link == link
        {
            storage_item_handler(ReplayedStorageItem::Permanent(permanent_arg))?;
            last_committed_link = link;
            continue;
        }

        // The commit doesn't link to the next permanent storage item, like when that one was lost
        // in a crash while its commit reached the disk
        permanent_log_stream.end_before_last_entry();
        temporary_log_stream.end_before_last_entry();
        break;
    }
    if maybe_base_block_page_offset.is_some() {
        return Ok(None);
    }

    Ok(Some(ReplayedLogs {
        permanent_log_stream,
        temporary_log_stream,
        last_committed_link,
    }))
}

impl<StorageBackend> StorageBackendAdapter<StorageBackend>
where
    StorageBackend: ClientDatabaseStorageBackend,
{
    /// Find where both logs start and call the storage item handler for every storage item in the
    /// order they were written in.
    ///
    /// Every commit takes the next storage item of the permanent log, which must be the one it
    /// links to, otherwise both logs end in front of them. Page groups on neither log are free, the
    /// ones with the oldest data are reused first.
    ///
    /// Headers of temporary page groups are candidates for where the temporary log starts, the one
    /// with the highest sequence number first. A candidate names the base block, the temporary log
    /// starts after the header of its page group (the first temporary page group if there is no
    /// base block), and the permanent log is replayed up to the storage item that header recorded
    /// as committed. Blocks in front of the base block are not replayed, and there has to be a
    /// block exactly at its page offset. The candidate is where the temporary log starts if the
    /// temporary log reaches its page group. Otherwise, like when the candidate was written while
    /// writes in front of it were still in flight and some of them were lost in a crash, replay
    /// starts over with the header of the last page group the temporary log reached as the
    /// candidate, unless it was tried already, then with the next candidate. The storage item
    /// handler gets [`ReplayedStorageItem::Start`] every time replay starts.
    ///
    /// Without a candidate where the temporary log can start, the temporary log is empty, so
    /// nothing is replayed (see the crate documentation).
    pub(crate) async fn open<StorageItemHandler>(
        write_buffer_size: usize,
        mut storage_item_handler: StorageItemHandler,
        storage_backend: StorageBackend,
    ) -> Result<Self, ClientDatabaseError>
    where
        StorageItemHandler: FnMut(ReplayedStorageItem) -> Result<(), ClientDatabaseError>,
    {
        let permanent_log_stream =
            LogStream::<_, StorageItemPermanent>::new(&storage_backend).await?;
        let database_parameters = permanent_log_stream.database_parameters();
        let page_group_size = database_parameters.page_group_size;
        let page_group_headers =
            read_page_group_headers(&storage_backend, database_parameters).await?;
        let page_group_header = |page_group_index: u32| {
            page_group_headers
                .get(usize::try_from(page_group_index).ok()?)
                .copied()
                .flatten()
        };
        let mut candidates = (0..)
            .zip(&page_group_headers)
            .filter_map(|(page_group_index, maybe_header)| {
                let header = (*maybe_header)?;
                header.maybe_temporary_header?;

                Some((header.sequence_number, page_group_index))
            })
            .collect::<Vec<_>>();
        // The highest sequence number first
        candidates.sort_unstable_by(|left, right| right.cmp(left));
        let mut tried_candidates = Vec::new();
        let next_candidate = |tried_candidates: &[u32]| {
            candidates
                .iter()
                .map(|&(_sequence_number, page_group_index)| page_group_index)
                .find(|page_group_index| !tried_candidates.contains(page_group_index))
        };
        // A failed attempt replayed a part of the permanent log, which is read again from its
        // beginning for the next one
        let mut maybe_permanent_log_stream = Some(permanent_log_stream);
        let mut maybe_candidate = next_candidate(&tried_candidates);
        let (replayed_logs, base_block_page_offset) = loop {
            // The page group the temporary log starts in with its header that is accepted as it
            // is (`None` for the first temporary page group, where the log starts with the header),
            // the committed link and the base block
            let (maybe_start_header, committed_link, base_block_page_offset) =
                if let Some(candidate) = maybe_candidate {
                    tried_candidates.push(candidate);
                    let base_block_page_offset = page_group_header(candidate)
                        .and_then(|header| header.maybe_temporary_header)
                        .expect(
                            "Candidates and page groups whose headers the temporary log accepted \
                            have temporary headers; qed",
                        )
                        .base_block_page_offset;
                    let start_page_group_index = base_block_page_offset.page_offset().map_or(
                        PageGroupKind::Temporary.first_page_group_index(),
                        |page_offset| page_offset / page_group_size,
                    );
                    let Some((start_header, start_temporary_header)) =
                        page_group_header(start_page_group_index)
                            .and_then(|header| Some((header, header.maybe_temporary_header?)))
                    else {
                        debug!(
                            candidate,
                            start_page_group_index,
                            "Base block of the candidate is not in a temporary page group"
                        );
                        maybe_candidate = next_candidate(&tried_candidates);
                        continue;
                    };

                    (
                        Some((start_page_group_index, start_header)),
                        start_temporary_header.committed_link,
                        base_block_page_offset,
                    )
                } else {
                    // The first temporary page group only starts the log with the first header of
                    // the log, which is a candidate that works, so the log is empty. Headers of the
                    // old log keep higher sequence numbers, so later opens try them first until
                    // their page groups are reused, which costs time, but replays nothing.
                    if !candidates.is_empty() {
                        warn!("No valid temporary log start was found, the database starts empty");
                    }

                    (None, StorageItemLink::NONE, BaseBlockPageOffset::NONE)
                };

            storage_item_handler(ReplayedStorageItem::Start {
                has_base_block: base_block_page_offset != BaseBlockPageOffset::NONE,
            })?;
            let permanent_log_stream = match maybe_permanent_log_stream.take() {
                Some(permanent_log_stream) => permanent_log_stream,
                None => LogStream::<_, StorageItemPermanent>::new(&storage_backend).await?,
            };
            let temporary_log_stream = match maybe_start_header {
                Some((start_page_group_index, start_header)) => {
                    LogStream::<_, StorageItemTemporary>::new_after_header(
                        &permanent_log_stream,
                        start_page_group_index,
                        &start_header,
                    )
                    .await?
                }
                None => LogStream::<_, StorageItemTemporary>::new(&permanent_log_stream).await?,
            };
            let maybe_replayed_logs = replay_logs(
                permanent_log_stream,
                temporary_log_stream,
                committed_link,
                base_block_page_offset,
                &mut storage_item_handler,
            )
            .await?;

            let Some(candidate) = maybe_candidate else {
                let replayed_logs = maybe_replayed_logs.expect(
                    "Without a committed link and a base block replay always succeeds; qed",
                );
                break (replayed_logs, base_block_page_offset);
            };
            let Some(replayed_logs) = maybe_replayed_logs else {
                debug!(
                    candidate,
                    ?base_block_page_offset,
                    "Replay can't start at the base block of the candidate"
                );
                maybe_candidate = next_candidate(&tried_candidates);
                continue;
            };
            let reached_page_group_indices = replayed_logs
                .temporary_log_stream
                .reached_page_group_indices();
            if reached_page_group_indices.contains(&candidate) {
                break (replayed_logs, base_block_page_offset);
            }
            debug!(
                candidate,
                ?reached_page_group_indices,
                "Temporary log doesn't reach the page group of the candidate"
            );
            maybe_candidate = reached_page_group_indices
                .last()
                .copied()
                .filter(|page_group_index| !tried_candidates.contains(page_group_index))
                .or_else(|| next_candidate(&tried_candidates));
        };

        let ReplayedLogs {
            permanent_log_stream,
            temporary_log_stream,
            last_committed_link,
        } = replayed_logs;
        let (permanent_log_end, mut used_page_groups) = permanent_log_stream.finish();
        let (temporary_log_end, temporary_page_groups) = temporary_log_stream.finish();
        used_page_groups.extend_from_slice(&temporary_page_groups);
        used_page_groups.sort_unstable();
        if let Some(&[page_group_index, _]) = used_page_groups
            .array_windows()
            .find(|[left, right]| left == right)
        {
            return Err(ClientDatabaseError::PageGroupUsedMoreThanOnce { page_group_index });
        }
        let mut free_page_groups = page_group_headers
            .iter()
            .zip(0..)
            .filter(|(_maybe_header, page_group_index)| {
                used_page_groups.binary_search(page_group_index).is_err()
            })
            .collect::<Vec<_>>();
        // `None` is in front of any sequence number, so page groups without a temporary header go
        // first. Temporary headers at or above the next sequence number of the temporary log are
        // left from a tail of the log that was cut off after a crash and go first too.
        free_page_groups.sort_unstable_by_key(|&(maybe_header, page_group_index)| {
            let maybe_sequence_number = maybe_header.and_then(|header| {
                (header.maybe_temporary_header.is_some()
                    && header.sequence_number < temporary_log_end.next_sequence_number)
                    .then_some(header.sequence_number)
            });

            (maybe_sequence_number, page_group_index)
        });
        let free_page_groups = free_page_groups
            .into_iter()
            .map(|(_maybe_header, page_group_index)| page_group_index)
            .collect();

        let session_value = SessionValue::random()
            .map_err(|error| ClientDatabaseError::FailedToGenerateSessionValue { error })?;

        Ok(Self {
            database_parameters,
            storage_backend,
            write_buffer: iter::repeat_with(|| WriteBufferEntry::Free(OwnedPages::EMPTY))
                .take(write_buffer_size)
                .collect(),
            log_ends: enum_map! {
                PageGroupKind::Permanent => permanent_log_end,
                PageGroupKind::Temporary => temporary_log_end,
            },
            temporary_page_groups: VecDeque::from(temporary_page_groups),
            base_block_page_offset,
            free_page_groups,
            pending_commit: None,
            last_committed_link,
            session_value,
            had_write_failure: false,
        })
    }

    pub(crate) async fn format(
        storage_backend: &StorageBackend,
        options: ClientDatabaseFormatOptions,
    ) -> Result<(), ClientDatabaseFormatError> {
        let page_group_size = options.page_group_size.get();
        check_page_group_size(page_group_size, storage_backend.num_pages())
            .map_err(|error| ClientDatabaseFormatError::InvalidPageGroupSize { error })?;

        let mut buffer = OwnedPages::EMPTY;

        if !options.force {
            let (result, read_buffer) = storage_backend
                .read(buffer, 1, 0)
                .await
                .map_err(|_error| ClientDatabaseFormatError::ReadRequestCancelled)?;
            result.map_err(|error| ClientDatabaseFormatError::ReadError {
                error: error.into(),
            })?;
            let pages = read_buffer.into_shared();

            if first_page_group_header(&pages).is_some() {
                return Err(ClientDatabaseFormatError::AlreadyFormatted);
            }

            buffer = reclaim_buffer(pages);
        }

        let container = StorageItemContainer {
            sequence_number: 0,
            storage_item: StorageItemPermanent::PageGroupHeader(PageGroupHeaderPrefix::new(
                DatabaseParameters {
                    database_id: DatabaseId::new({
                        let mut id = [0; 32];
                        SysRng.try_fill_bytes(&mut id)?;
                        id
                    }),
                    database_version: DATABASE_VERSION,
                    page_group_size,
                },
                PageGroupKind::Permanent,
            )?),
        };
        // Page group header always takes a single page, just like when it is written in front of
        // another storage item
        let layout = StorageItemLayout::new(&container.storage_item).map_err(io::Error::other)?;
        Self::write_pages_to_buffer(
            &container,
            layout,
            None,
            StorageItemLink::NONE,
            SessionValue::random().map_err(|error| {
                ClientDatabaseFormatError::FailedToGenerateSessionValue { error }
            })?,
            &mut buffer,
            0,
        )?;

        let (result, _buffer) = storage_backend
            .write(buffer.into_shared(), 0)
            .await
            .map_err(|_cancelled| ClientDatabaseFormatError::WriteRequestCancelled)?;
        result.map_err(io::Error::from)?;

        Ok(())
    }

    pub(super) async fn read_storage_item<SI>(
        &self,
        write_location: WriteLocation,
    ) -> io::Result<SI>
    where
        SI: UniqueStorageItem,
    {
        // The write may not have reached the storage backend yet. Entries of older writes at the
        // same location may be left from before its page group was freed and reused, the newest
        // one is the storage item at that location.
        if let Some(item_pages) = self.write_buffer.iter().rev().find_map(|entry| {
            if let WriteBufferEntry::Occupied {
                location,
                item_pages,
                receiver: _,
            } = entry
                && *location == write_location
            {
                Some(item_pages)
            } else {
                None
            }
        }) {
            let (container, _num_pages) = StorageItemContainer::read_from_pages(item_pages)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;

            return Ok(container.storage_item);
        }

        let WriteLocation {
            page_offset,
            num_pages,
        } = write_location;

        let (result, pages) = self
            .storage_backend
            .read(OwnedPages::EMPTY, num_pages, page_offset)
            .await
            .map_err(|_cancelled| {
                io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Storage backend read was aborted",
                )
            })?;
        result?;

        let (container, _num_pages) =
            StorageItemContainer::read_from_pages(&pages.into_shared())
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;

        Ok(container.storage_item)
    }

    pub(super) async fn write_storage_item<SI>(
        &mut self,
        storage_item: SI,
    ) -> io::Result<WriteLocation>
    where
        SI: UniqueStorageItem,
    {
        self.write_storage_item_on_submitted(storage_item, |_location| {})
            .await
    }

    /// Like [`Self::write_storage_item()`], but calls `on_submitted` with the location of
    /// `storage_item` once its write is submitted, even if this future is dropped afterwards
    pub(super) async fn write_storage_item_on_submitted<SI, OnSubmitted>(
        &mut self,
        storage_item: SI,
        on_submitted: OnSubmitted,
    ) -> io::Result<WriteLocation>
    where
        SI: UniqueStorageItem,
        OnSubmitted: FnOnce(WriteLocation),
    {
        debug_assert!(
            !storage_item.is_page_group_header()
                && storage_item.as_next_page_group().is_none()
                && storage_item.committed_link().is_none(),
            "Page group headers, next page group entries and commits are written by the adapter \
            itself"
        );

        if self.had_write_failure {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Previous write operation failed, writes are not allowed until restart",
            ));
        }

        self.write_storage_item_inner(storage_item, on_submitted)
            .await
            .inspect_err(|_error| {
                self.had_write_failure = true;
            })
    }

    /// Whether the base block recorded in the next temporary page group header is in the page
    /// group of `page_offset`
    pub(super) fn is_base_block_in_page_group_of(&self, page_offset: u32) -> bool {
        let page_group_size = self.database_parameters.page_group_size;

        self.base_block_page_offset
            .page_offset()
            .is_some_and(|base_block_page_offset| {
                base_block_page_offset / page_group_size == page_offset / page_group_size
            })
    }

    /// Whether the storage item at `page_offset` is in a temporary page group in front of the page
    /// group of the base block at `base_block_page_offset`
    pub(super) fn is_in_front_of_base_block(
        &self,
        page_offset: u32,
        base_block_page_offset: u32,
    ) -> bool {
        let page_group_size = self.database_parameters.page_group_size;
        let page_group_index = page_offset / page_group_size;
        let base_block_page_group_index = base_block_page_offset / page_group_size;

        self.temporary_page_groups
            .iter()
            .take_while(|&&index| index != base_block_page_group_index)
            .any(|&index| index == page_group_index)
    }

    /// Record the base block at `page_offset` in the next temporary page group header, which frees
    /// temporary page groups in front of its page group.
    ///
    /// Nothing that is still needed may be in those page groups.
    pub(super) fn set_base_block(&mut self, page_offset: u32) {
        self.base_block_page_offset = BaseBlockPageOffset::new(page_offset);
    }

    /// Move temporary page groups in front of the page group of the base block to the back of free
    /// page groups
    fn free_temporary_page_groups_in_front_of_base_block(&mut self) {
        let Some(base_block_page_offset) = self.base_block_page_offset.page_offset() else {
            return;
        };
        let base_block_page_group_index =
            base_block_page_offset / self.database_parameters.page_group_size;
        if !self
            .temporary_page_groups
            .contains(&base_block_page_group_index)
        {
            error!(
                base_block_page_offset,
                "Base block is not in a temporary page group of the log, this is an implementation \
                bug"
            );
            return;
        }

        while let Some(&page_group_index) = self.temporary_page_groups.front()
            && page_group_index != base_block_page_group_index
        {
            self.temporary_page_groups.pop_front();
            self.free_page_groups.push_back(page_group_index);
        }
    }

    /// Write the commit left pending by a dropped future, if there is one
    pub(super) async fn write_pending_commit(&mut self) -> io::Result<()> {
        if self.had_write_failure {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Previous write operation failed, writes are not allowed until restart",
            ));
        }

        self.write_pending_commit_inner()
            .await
            .inspect_err(|_error| {
                self.had_write_failure = true;
            })
    }

    /// Write `storage_item` at the end of the log of its page group kind, followed by its commit if
    /// it is permanent.
    ///
    /// A commit left pending by a dropped future is written first.
    async fn write_storage_item_inner<SI, OnSubmitted>(
        &mut self,
        storage_item: SI,
        on_submitted: OnSubmitted,
    ) -> io::Result<WriteLocation>
    where
        SI: UniqueStorageItem,
        OnSubmitted: FnOnce(WriteLocation),
    {
        self.write_pending_commit_inner().await?;
        let write_location = self.write_entry(storage_item, on_submitted).await?;
        self.write_pending_commit_inner().await?;

        Ok(write_location)
    }

    /// Write the commit of [`Self::pending_commit`], if there is one
    async fn write_pending_commit_inner(&mut self) -> io::Result<()> {
        if let Some(link) = self.pending_commit {
            self.write_entry(
                StorageItemTemporary::Commit(StorageItemTemporaryCommit { link }),
                |_location| {},
            )
            .await?;
        }

        Ok(())
    }

    /// Write `storage_item` at the end of the log of its page group kind and call `on_submitted`
    /// with its location once its write is submitted.
    ///
    /// If it doesn't fit into the rest of the active page group, a next page group entry is written
    /// first, and the storage item goes into the next page group with its header in front.
    async fn write_entry<SI, OnSubmitted>(
        &mut self,
        storage_item: SI,
        on_submitted: OnSubmitted,
    ) -> io::Result<WriteLocation>
    where
        SI: UniqueStorageItem,
        OnSubmitted: FnOnce(WriteLocation),
    {
        let page_group_size = self.database_parameters.page_group_size;
        let layout = StorageItemLayout::new(&storage_item)
            .map_err(|error| io::Error::new(io::ErrorKind::QuotaExceeded, error))?;
        let num_pages = layout.num_pages;
        let max_num_pages = page_group_size - NUM_PAGE_GROUP_OVERHEAD_PAGES;
        if num_pages > max_num_pages {
            return Err(io::Error::new(
                io::ErrorKind::QuotaExceeded,
                format!(
                    "Storage item is too large: {num_pages} pages, max supported is \
                    {max_num_pages} pages"
                ),
            ));
        }

        // The storage item must leave a page for a next page group entry, which it always does in
        // an empty page group
        if self.log_ends[SI::PAGE_GROUP_KIND].inner_next_page_offset + num_pages >= page_group_size
        {
            let Some(&page_group_index) = self.free_page_groups.front() else {
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    "No free pages available to write a new storage item",
                ));
            };
            let next_page_group =
                SI::from_next_page_group(StorageItemNextPageGroup { page_group_index });
            let next_page_group_layout =
                StorageItemLayout::new(&next_page_group).map_err(io::Error::other)?;
            self.write_log_entry(next_page_group, next_page_group_layout, |_location| {})
                .await?;
        }

        self.write_log_entry(storage_item, layout, on_submitted)
            .await
    }

    /// Write `storage_item` with `layout` at the end of the log of its page group kind, with a page
    /// group header in front of it if the active page group is empty, and return its location.
    /// `on_submitted` is called with its location once it is submitted.
    ///
    /// Taking a free write buffer entry is the only await before the write is submitted, and
    /// nothing that affects the log changes before it, so a dropped future leaves no gap in the
    /// log.
    async fn write_log_entry<SI, OnSubmitted>(
        &mut self,
        storage_item: SI,
        layout: StorageItemLayout,
        on_submitted: OnSubmitted,
    ) -> io::Result<WriteLocation>
    where
        SI: UniqueStorageItem,
        OnSubmitted: FnOnce(WriteLocation),
    {
        let page_group_kind = SI::PAGE_GROUP_KIND;
        let page_group_size = self.database_parameters.page_group_size;
        let log_end = &self.log_ends[page_group_kind];
        let previous_link = log_end.last_link;
        let maybe_page_group_header = if log_end.inner_next_page_offset == 0 {
            // Only the first temporary page group can be missing, in a storage backend with a
            // single page group
            if log_end.page_group_index >= self.storage_backend.num_pages() / page_group_size {
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    format!("Page group {} doesn't exist", log_end.page_group_index),
                ));
            }

            Some(StorageItemContainer {
                sequence_number: log_end.next_sequence_number,
                storage_item: SI::from_page_group_header(
                    PageGroupHeaderPrefix::new(self.database_parameters, page_group_kind)
                        .map_err(io::Error::other)?,
                    self.last_committed_link,
                    self.base_block_page_offset,
                ),
            })
        } else {
            None
        };
        let container = StorageItemContainer {
            sequence_number: log_end.next_sequence_number
                + u64::from(maybe_page_group_header.is_some()),
            storage_item,
        };
        let num_pages = layout.num_pages;

        // In case buffering is disabled, a buffer is allocated on demand below
        let maybe_buffer = if self.write_buffer.is_empty() {
            None
        } else {
            Some(self.take_write_buffer_entry().await?)
        };

        let log_end = &mut self.log_ends[page_group_kind];
        let write_page_offset =
            log_end.page_group_index * page_group_size + log_end.inner_next_page_offset;
        log_end.next_sequence_number = container.sequence_number + 1;
        if let Some(next_page_group) = container.storage_item.as_next_page_group() {
            let page_group_index = self
                .free_page_groups
                .pop_front()
                .expect("Caller checked there is one, waiting doesn't change page groups; qed");
            debug_assert_eq!(
                page_group_index, next_page_group.page_group_index,
                "Caller names the first free page group"
            );
            log_end.page_group_index = page_group_index;
            log_end.inner_next_page_offset = 0;
            if page_group_kind == PageGroupKind::Temporary {
                self.temporary_page_groups.push_back(page_group_index);
            }
        } else {
            // Add a page that corresponds to the page group header
            log_end.inner_next_page_offset +=
                num_pages + u32::from(maybe_page_group_header.is_some());
        }

        let is_buffered = maybe_buffer.is_some();
        let mut buffer = maybe_buffer.unwrap_or(OwnedPages::EMPTY);
        let (page_offset, link) = match Self::write_pages_to_buffer(
            &container,
            layout,
            maybe_page_group_header.as_ref(),
            previous_link,
            self.session_value,
            &mut buffer,
            write_page_offset,
        ) {
            Ok(result) => result,
            Err(error) => {
                if is_buffered {
                    self.write_buffer.push_back(WriteBufferEntry::Free(buffer));
                }
                return Err(error);
            }
        };
        self.log_ends[page_group_kind].last_link = link;
        if let Some(committed_link) = container.storage_item.committed_link() {
            self.last_committed_link = committed_link;
            self.pending_commit = None;
        } else if page_group_kind == PageGroupKind::Permanent
            && container.storage_item.as_next_page_group().is_none()
        {
            self.pending_commit = Some(link);
        }
        // Reaching the header in the temporary log implies that everything in front of it is there,
        // so the base block recorded in it is where replay can start
        if page_group_kind == PageGroupKind::Temporary && maybe_page_group_header.is_some() {
            self.free_temporary_page_groups_in_front_of_base_block();
        }
        let location = WriteLocation {
            page_offset,
            num_pages,
        };
        on_submitted(location);

        // In case buffering is disabled, wait for write to finish
        if !is_buffered {
            let (result, _buffer) = self
                .storage_backend
                .write(buffer.into_shared(), write_page_offset)
                .await
                .map_err(|_cancelled| {
                    io::Error::new(
                        io::ErrorKind::Interrupted,
                        "Storage backend write was aborted",
                    )
                })?;
            result?;

            return Ok(location);
        }

        let buffer = buffer.into_shared();
        let item_pages = if maybe_page_group_header.is_some() {
            buffer
                .get_slice(SharedPages::ALIGN..)
                .and_then(|item_pages| item_pages.try_into_start_align().ok())
                .expect(
                    "Page group header page is in front of storage item pages, which start at a \
                    page boundary; qed",
                )
        } else {
            buffer.clone()
        };
        let receiver = self.storage_backend.write(buffer, write_page_offset);
        self.write_buffer.push_back(WriteBufferEntry::Occupied {
            location,
            item_pages,
            receiver,
        });

        Ok(location)
    }

    /// Wait for the first write buffer entry that is free or whose write finished, remove it and
    /// return its buffer.
    ///
    /// Entries in front of it are still in flight, so entries are reused in the order they were
    /// occupied, which bounds how long a finished write keeps its pages in memory.
    async fn take_write_buffer_entry(&mut self) -> io::Result<OwnedPages> {
        future::poll_fn(|cx| {
            for index in 0..self.write_buffer.len() {
                let written_buffer = match &mut self.write_buffer[index] {
                    WriteBufferEntry::Free(_buffer) => None,
                    WriteBufferEntry::Occupied {
                        location: _,
                        item_pages: _,
                        receiver,
                    } => match receiver.poll_unpin(cx) {
                        Poll::Ready(Ok((Ok(()), buffer))) => Some(buffer),
                        // Write failed, the entry stays occupied since its pages may not be in the
                        // storage backend
                        Poll::Ready(Ok((Err(error), _buffer))) => {
                            return Poll::Ready(Err(io::Error::from(error)));
                        }
                        Poll::Ready(Err(_cancelled)) => {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::Interrupted,
                                "Storage backend write was aborted",
                            )));
                        }
                        Poll::Pending => {
                            continue;
                        }
                    },
                };

                // The entry is removed before the written buffer is reclaimed, since pages of the
                // storage item reference it. The buffer is reused unless it is still referenced
                // elsewhere (like by storage items that were read from it), in which case a new
                // one will be allocated.
                let buffer = match self.write_buffer.remove(index) {
                    Some(WriteBufferEntry::Free(buffer)) => buffer,
                    Some(WriteBufferEntry::Occupied {
                        location: _,
                        item_pages: _,
                        receiver: _,
                    })
                    | None => written_buffer
                        .and_then(|buffer| buffer.try_into_owned().ok())
                        .unwrap_or(OwnedPages::EMPTY),
                };
                return Poll::Ready(Ok(buffer));
            }

            Poll::Pending
        })
        .await
    }

    /// Write a storage item with `layout` with an optional page group header in front of it into
    /// `buffer`, replacing its contents.
    ///
    /// The first of them links to the storage item `previous_link` links to, both have
    /// `session_value`.
    ///
    /// Returns page offset at which an item is written based on `preliminary_page_offset` and the
    /// link to the storage item.
    #[inline(always)]
    fn write_pages_to_buffer<SI>(
        container: &StorageItemContainer<SI>,
        layout: StorageItemLayout,
        maybe_page_group_header: Option<&StorageItemContainer<SI>>,
        previous_link: StorageItemLink,
        session_value: SessionValue,
        buffer: &mut OwnedPages,
        preliminary_page_offset: u32,
    ) -> io::Result<(u32, StorageItemLink)>
    where
        SI: StorageItem,
    {
        // Content is replaced, so nothing is copied if the buffer has to grow
        buffer.truncate(0);
        let num_pages_to_write = layout.num_pages + u32::from(maybe_page_group_header.is_some());
        num_pages_to_write
            .checked_mul(OwnedPages::ALIGN)
            .ok_or(AllocationError::CapacityOverflow)
            .and_then(|length| buffer.try_ensure_capacity(length))
            .map_err(|error| io::Error::new(io::ErrorKind::OutOfMemory, error))?;

        let (result, page_offset) = if let Some(page_group_header) = maybe_page_group_header {
            let page_group_header_layout = StorageItemLayout::new(&page_group_header.storage_item)
                .map_err(io::Error::other)?;
            let result = page_group_header
                .write_to_pages(
                    page_group_header_layout,
                    previous_link,
                    session_value,
                    buffer,
                )
                .and_then(|page_group_header_link| {
                    container.write_to_pages(layout, page_group_header_link, session_value, buffer)
                });

            // +1 because the page header was written in front of the storage item
            (result, preliminary_page_offset + 1)
        } else {
            (
                container.write_to_pages(layout, previous_link, session_value, buffer),
                preliminary_page_offset,
            )
        };
        let link = result.map_err(|error| io::Error::new(io::ErrorKind::OutOfMemory, error))?;

        Ok((page_offset, link))
    }
}
