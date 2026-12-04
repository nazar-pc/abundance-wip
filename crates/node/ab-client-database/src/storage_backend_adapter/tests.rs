use crate::page_group::next_page_group::StorageItemNextPageGroup;
use crate::page_group::page_group_header::{DatabaseParameters, PageGroupHeaderPrefix};
use crate::page_group::permanent::StorageItemPermanent;
use crate::page_group::slice::StorageItemSlice;
use crate::page_group::temporary::StorageItemTemporary;
use crate::page_group::temporary::block::StorageItemTemporaryBlock;
use crate::page_group::temporary::commit::StorageItemTemporaryCommit;
use crate::page_group::temporary::page_group_header::{
    BaseBlockPageOffset, StorageItemTemporaryPageGroupHeader,
};
use crate::storage_backend::{ClientDatabaseStorageBackend, OwnedPages};
use crate::storage_backend_adapter::log::LogStream;
use crate::storage_backend_adapter::storage_item::fields::{FieldsReader, FieldsWriter};
use crate::storage_backend_adapter::storage_item::{
    EncodedStorageItem, SessionValue, StorageItem, StorageItemContainer, StorageItemError,
    StorageItemLayout, StorageItemLink,
};
use crate::storage_backend_adapter::{
    DATABASE_VERSION, PageGroupKind, ReplayedStorageItem, StorageBackendAdapter, WriteLocation,
};
use crate::test_utils::{
    CHAIN_PARAMETERS, Fault, HugeStorageBackend, MemoryStorageBackend, database_options,
    genesis_block_builder, open_database, open_database_with_options, segment_header,
};
use crate::{
    ClientDatabase, ClientDatabaseError, ClientDatabaseFormatOptions, ClientDatabaseOptions,
    DatabaseId, PageGroupSizeError,
};
use ab_aligned_buffer::SharedAlignedBuffer;
use ab_core_primitives::block::BlockNumber;
use ab_core_primitives::block::owned::OwnedBeaconChainBlock;
use ab_core_primitives::segments::SegmentHeader;
use ab_core_primitives::trees::BlockMerkleMountainRange;
use futures::FutureExt;
use futures::executor::block_on;
use std::collections::VecDeque;
use std::num::{NonZeroU8, NonZeroU32, NonZeroU64};
use std::ops::Range;
use std::{assert_matches, io};
use triomphe::Arc;

/// Pages of `storage_item` with `sequence_number` that links to the storage item `previous_link`
/// links to
fn storage_item_pages<SI>(
    sequence_number: u64,
    storage_item: SI,
    previous_link: StorageItemLink,
) -> OwnedPages
where
    SI: StorageItem,
{
    let container = StorageItemContainer {
        sequence_number,
        storage_item,
    };
    let mut pages = OwnedPages::EMPTY;
    StorageBackendAdapter::<MemoryStorageBackend>::write_pages_to_buffer(
        &container,
        StorageItemLayout::new(&container.storage_item).unwrap(),
        None,
        previous_link,
        SessionValue::random().unwrap(),
        &mut pages,
        0,
    )
    .unwrap();

    pages
}

/// Write `storage_item` with `sequence_number` that links to the storage item `previous_link` links
/// to at `page_offset`, bypassing the storage backend adapter, and return the link to it
fn write_storage_item_at<SI>(
    storage_backend: &MemoryStorageBackend,
    page_offset: u32,
    sequence_number: u64,
    storage_item: SI,
    previous_link: StorageItemLink,
) -> StorageItemLink
where
    SI: StorageItem,
{
    let pages = storage_item_pages(sequence_number, storage_item, previous_link).into_shared();
    let link = EncodedStorageItem::read_from_pages(&pages).unwrap().link;
    block_on(storage_backend.write(pages, page_offset))
        .unwrap()
        .0
        .unwrap();

    link
}

/// Write the header of a page group of the kind of its prefix at `page_offset`, with
/// `sequence_number` and linking to the storage item `previous_link` links to, bypassing the
/// storage backend adapter. The rest of `header` is only written for a temporary page group.
/// Returns the link to the header.
fn write_page_group_header_at(
    storage_backend: &MemoryStorageBackend,
    page_offset: u32,
    sequence_number: u64,
    header: StorageItemTemporaryPageGroupHeader,
    previous_link: StorageItemLink,
) -> StorageItemLink {
    match header.prefix.page_group_kind {
        PageGroupKind::Permanent => write_storage_item_at(
            storage_backend,
            page_offset,
            sequence_number,
            StorageItemPermanent::PageGroupHeader(header.prefix),
            previous_link,
        ),
        PageGroupKind::Temporary => write_storage_item_at(
            storage_backend,
            page_offset,
            sequence_number,
            StorageItemTemporary::PageGroupHeader(header),
            previous_link,
        ),
    }
}

/// Temporary page group header with `prefix` and no committed permanent storage item or base block,
/// the rest of a permanent page group header is ignored by [`write_page_group_header_at()`]
fn page_group_header(prefix: PageGroupHeaderPrefix) -> StorageItemTemporaryPageGroupHeader {
    StorageItemTemporaryPageGroupHeader {
        prefix,
        committed_link: StorageItemLink::NONE,
        base_block_page_offset: BaseBlockPageOffset::NONE,
    }
}

/// Page group header of either kind at `page_offset` with the link to the storage item in front of
/// it, the header of a permanent page group is returned as [`page_group_header()`] of its prefix
fn read_page_group_header(
    storage_backend: &MemoryStorageBackend,
    page_offset: u32,
) -> (
    StorageItemContainer<StorageItemTemporaryPageGroupHeader>,
    StorageItemLink,
) {
    let (result, page) = block_on(storage_backend.read(OwnedPages::EMPTY, 1, page_offset)).unwrap();
    result.unwrap();
    let storage_item = EncodedStorageItem::read_from_pages(&page.into_shared()).unwrap();
    let previous_link = storage_item.previous_link;
    let prefix = storage_item
        .decode_page_group_header_prefix()
        .unwrap()
        .unwrap();
    let container = match prefix.page_group_kind {
        PageGroupKind::Permanent => StorageItemContainer {
            sequence_number: storage_item.sequence_number,
            storage_item: page_group_header(prefix),
        },
        PageGroupKind::Temporary => {
            let StorageItemContainer {
                sequence_number,
                storage_item: StorageItemTemporary::PageGroupHeader(header),
            } = storage_item.decode().unwrap()
            else {
                panic!("Not a page group header");
            };

            StorageItemContainer {
                sequence_number,
                storage_item: header,
            }
        }
    };

    (container, previous_link)
}

/// Replace the page group header at `page_offset` with the one `modify` makes of it, keeping the
/// link to the storage item in front of it
fn modify_page_group_header<Modify>(
    storage_backend: &MemoryStorageBackend,
    page_offset: u32,
    modify: Modify,
) where
    Modify: FnOnce(&mut StorageItemContainer<StorageItemTemporaryPageGroupHeader>),
{
    let (mut container, previous_link) = read_page_group_header(storage_backend, page_offset);
    modify(&mut container);

    write_page_group_header_at(
        storage_backend,
        page_offset,
        container.sequence_number,
        container.storage_item,
        previous_link,
    );
}

#[test]
fn open_rejects_page_group_size_larger_than_storage_backend() {
    // As if the page group header was corrupted or written for a different storage backend
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(2 * page_group_size.get(), page_group_size);
    let num_pages = storage_backend.num_pages();
    modify_page_group_header(&storage_backend, 0, |container| {
        container.storage_item.prefix.page_group_size = num_pages + 1;
    });

    let result = open_database_with_options(database_options(&storage_backend));
    let Err(ClientDatabaseError::InvalidPageGroupSize {
        error:
            PageGroupSizeError::TooLarge {
                page_group_size,
                num_pages: error_num_pages,
            },
    }) = result
    else {
        panic!("Unexpected result: {:?}", result.err());
    };
    assert_eq!(
        (page_group_size, error_num_pages),
        (num_pages + 1, num_pages)
    );
}

#[test]
fn open_rejects_invalid_first_page_group_header() {
    let open_with_first_page_group_header = |modify: fn(&mut PageGroupHeaderPrefix)| {
        let page_group_size = NonZeroU32::new(4).unwrap();
        let storage_backend =
            MemoryStorageBackend::with_size(2 * page_group_size.get(), page_group_size);
        modify_page_group_header(&storage_backend, 0, |container| {
            modify(&mut container.storage_item.prefix);
        });
        open_database_with_options(database_options(&storage_backend)).err()
    };

    assert_matches!(
        open_with_first_page_group_header(|page_group_header| {
            page_group_header.database_version += 1;
        }),
        Some(ClientDatabaseError::UnsupportedDatabaseVersion { database_version })
            if database_version == DATABASE_VERSION + 1
    );
    assert_matches!(
        open_with_first_page_group_header(|page_group_header| {
            page_group_header.page_group_size = 2;
        }),
        Some(ClientDatabaseError::InvalidPageGroupSize {
            error: PageGroupSizeError::TooSmall { page_group_size: 2 }
        })
    );
    assert_matches!(
        open_with_first_page_group_header(|page_group_header| {
            page_group_header.page_group_kind = PageGroupKind::Temporary;
        }),
        Some(ClientDatabaseError::NonPermanentFirstPageGroup)
    );
}

#[test]
fn open_rejects_unformatted_storage() {
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(2 * page_group_size.get(), page_group_size);
    block_on(storage_backend.write(OwnedPages::zeroed(OwnedPages::ALIGN).into_shared(), 0))
        .unwrap()
        .0
        .unwrap();

    assert_matches!(
        open_database_with_options(database_options(&storage_backend)),
        Err(ClientDatabaseError::Unformatted)
    );
}

#[test]
fn first_page_group_header_that_does_not_start_a_log_is_not_a_formatted_database() {
    // Formatting never writes such headers
    let modifications: [fn(&MemoryStorageBackend); _] = [
        // Sequence number 1
        |storage_backend| {
            modify_page_group_header(storage_backend, 0, |container| {
                container.sequence_number = 1;
            });
        },
        // Link to a storage item in front of it, which is the header itself
        |storage_backend| {
            let (container, previous_link) = read_page_group_header(storage_backend, 0);
            let page_group_header =
                StorageItemPermanent::PageGroupHeader(container.storage_item.prefix);
            let link =
                write_storage_item_at(storage_backend, 0, 0, page_group_header, previous_link);
            let page_group_header =
                StorageItemPermanent::PageGroupHeader(container.storage_item.prefix);
            write_storage_item_at(storage_backend, 0, 0, page_group_header, link);
        },
    ];
    for (index, modify) in modifications.into_iter().enumerate() {
        let page_group_size = NonZeroU32::new(4).unwrap();
        let storage_backend =
            MemoryStorageBackend::with_size(2 * page_group_size.get(), page_group_size);
        modify(&storage_backend);

        assert_matches!(
            open_database_with_options(database_options(&storage_backend)),
            Err(ClientDatabaseError::Unformatted),
            "Modification {index}"
        );
        block_on(ClientDatabase::<OwnedBeaconChainBlock, _>::format(
            &storage_backend,
            ClientDatabaseFormatOptions {
                page_group_size,
                force: false,
            },
        ))
        .unwrap();
    }
}

#[test]
fn chain_parameters_that_do_not_link_to_the_first_page_group_header_are_not_accepted() {
    // The chain parameters at page 1 link either to the header in front of them or to nothing, and
    // their commit follows the header of the first temporary page group
    for links_to_header in [true, false] {
        let page_group_size = NonZeroU32::new(4).unwrap();
        let storage_backend =
            MemoryStorageBackend::with_size(2 * page_group_size.get(), page_group_size);
        let (container, previous_link) = read_page_group_header(&storage_backend, 0);
        let header_link = write_storage_item_at(
            &storage_backend,
            0,
            0,
            StorageItemPermanent::PageGroupHeader(container.storage_item.prefix),
            previous_link,
        );
        let chain_parameters_link = write_storage_item_at(
            &storage_backend,
            1,
            1,
            StorageItemPermanent::ChainParameters(*CHAIN_PARAMETERS),
            if links_to_header {
                header_link
            } else {
                StorageItemLink::NONE
            },
        );
        let temporary_header_link = write_page_group_header_at(
            &storage_backend,
            page_group_size.get(),
            0,
            page_group_header(PageGroupHeaderPrefix {
                page_group_kind: PageGroupKind::Temporary,
                ..container.storage_item.prefix
            }),
            StorageItemLink::NONE,
        );
        write_storage_item_at(
            &storage_backend,
            page_group_size.get() + 1,
            1,
            StorageItemTemporary::Commit(StorageItemTemporaryCommit {
                link: chain_parameters_link,
            }),
            temporary_header_link,
        );

        let expected_page_offsets: &[u32] = if links_to_header { &[1] } else { &[] };
        assert_eq!(
            permanent_page_offsets(&storage_backend),
            expected_page_offsets,
            "Links to header: {links_to_header}"
        );
    }
}

#[test]
fn open_rejects_page_group_size_exceeding_buffer_capacity() {
    // Storage backend is large enough, but the page group doesn't fit into a buffer for reading it
    let first_page = storage_item_pages(
        0,
        StorageItemPermanent::PageGroupHeader(PageGroupHeaderPrefix {
            database_id: DatabaseId::new([1; _]),
            database_version: DATABASE_VERSION,
            page_group_kind: PageGroupKind::Permanent,
            padding: [0; _],
            page_group_size: u32::MAX,
            nonce: [0; _],
        }),
        StorageItemLink::NONE,
    );

    let result = block_on(ClientDatabase::<OwnedBeaconChainBlock, _>::open(
        ClientDatabaseOptions {
            block_confirmation_depth: BlockNumber::from(5),
            shard_confirmation_depth: BlockNumber::from(2),
            retarget_interval: BlockNumber::from(3),
            entropy_injection_interval: BlockNumber::from(2),
            entropy_injection_lookback_depth: NonZeroU8::new(2).unwrap(),
            shard_rotation_interval: BlockNumber::from(2),
            shard_rotation_delay: BlockNumber::from(2),
            retained_segments: NonZeroU64::new(2).unwrap(),
            genesis_block_builder,
            storage_backend: HugeStorageBackend {
                first_page: first_page.into_shared(),
            },
            ..
        },
    ));
    assert_matches!(
        result.err(),
        Some(ClientDatabaseError::InvalidPageGroupSize {
            error: PageGroupSizeError::ExceedsBufferCapacity {
                page_group_size: u32::MAX
            }
        })
    );
}

/// Open a storage backend adapter with `write_buffer_size` write buffer entries on
/// `storage_backend` and write [`CHAIN_PARAMETERS`] if it doesn't have chain parameters yet, like
/// [`ClientDatabase::open()`] does. Returns it together with the page offsets and segment headers
/// of temporary storage items in the order they were read in.
fn open_storage_backend_adapter_with_write_buffer_size(
    storage_backend: &MemoryStorageBackend,
    write_buffer_size: usize,
) -> (
    StorageBackendAdapter<MemoryStorageBackend>,
    Vec<(u32, Vec<SegmentHeader>)>,
) {
    let mut has_chain_parameters = false;
    let mut storage_items = Vec::new();
    let mut storage_backend_adapter = block_on(StorageBackendAdapter::open(
        write_buffer_size,
        |storage_item| {
            match storage_item {
                ReplayedStorageItem::Start { has_base_block: _ } => {
                    has_chain_parameters = false;
                    storage_items.clear();
                }
                ReplayedStorageItem::Permanent(arg) => {
                    assert_matches!(arg.storage_item, StorageItemPermanent::ChainParameters(_));
                    has_chain_parameters = true;
                }
                ReplayedStorageItem::Temporary(arg) => {
                    let StorageItemTemporary::SegmentHeaders(storage_item) = arg.storage_item
                    else {
                        panic!("Only segment headers are written");
                    };
                    storage_items.push((arg.page_offset, storage_item.entries));
                }
            }
            Ok(())
        },
        storage_backend.clone(),
    ))
    .unwrap();
    if !has_chain_parameters {
        block_on(
            storage_backend_adapter
                .write_storage_item(StorageItemPermanent::ChainParameters(*CHAIN_PARAMETERS)),
        )
        .unwrap();
    }

    (storage_backend_adapter, storage_items)
}

/// [`open_storage_backend_adapter_with_write_buffer_size()`] without write buffer entries
fn open_storage_backend_adapter(
    storage_backend: &MemoryStorageBackend,
) -> (
    StorageBackendAdapter<MemoryStorageBackend>,
    Vec<(u32, Vec<SegmentHeader>)>,
) {
    open_storage_backend_adapter_with_write_buffer_size(storage_backend, 0)
}

/// Page offsets of permanent storage items in the database on `storage_backend`, which are all
/// chain parameters in these tests
fn permanent_page_offsets(storage_backend: &MemoryStorageBackend) -> Vec<u32> {
    let mut page_offsets = Vec::new();
    block_on(StorageBackendAdapter::open(
        0,
        |storage_item| {
            match storage_item {
                ReplayedStorageItem::Start { has_base_block: _ } => page_offsets.clear(),
                ReplayedStorageItem::Permanent(arg) => page_offsets.push(arg.page_offset),
                ReplayedStorageItem::Temporary(_arg) => {}
            }
            Ok(())
        },
        storage_backend.clone(),
    ))
    .unwrap();

    page_offsets
}

/// Write a storage item with `segment_headers` and return its write location
fn write_segment_headers(
    storage_backend_adapter: &mut StorageBackendAdapter<MemoryStorageBackend>,
    segment_headers: Vec<SegmentHeader>,
) -> WriteLocation {
    block_on(
        storage_backend_adapter.write_storage_item(StorageItemTemporary::SegmentHeaders(
            StorageItemSlice {
                entries: segment_headers,
            },
        )),
    )
    .unwrap()
}

/// Write a storage item of one page of `page_group_kind`: chain parameters or a segment header
fn write_one_page_storage_item(
    storage_backend_adapter: &mut StorageBackendAdapter<MemoryStorageBackend>,
    page_group_kind: PageGroupKind,
) -> WriteLocation {
    match page_group_kind {
        PageGroupKind::Permanent => block_on(
            storage_backend_adapter
                .write_storage_item(StorageItemPermanent::ChainParameters(*CHAIN_PARAMETERS)),
        )
        .unwrap(),
        PageGroupKind::Temporary => {
            write_segment_headers(storage_backend_adapter, vec![segment_header(0)])
        }
    }
}

/// Write `storage_item` right after the last storage item of the log of `page_group_kind`,
/// bypassing `storage_backend_adapter`, whose active page group must have space for it. A
/// permanent storage item is committed through `storage_backend_adapter`. Returns its sequence
/// number, page offset and the link to it.
fn write_storage_item_after_log_end<SI>(
    storage_backend_adapter: &mut StorageBackendAdapter<MemoryStorageBackend>,
    page_group_kind: PageGroupKind,
    storage_item: SI,
) -> (u64, u32, StorageItemLink)
where
    SI: StorageItem,
{
    let log_end = storage_backend_adapter.log_ends[page_group_kind];
    let page_offset = log_end.page_group_index
        * storage_backend_adapter.database_parameters.page_group_size
        + log_end.inner_next_page_offset;
    let link = write_storage_item_at(
        &storage_backend_adapter.storage_backend,
        page_offset,
        log_end.next_sequence_number,
        storage_item,
        log_end.last_link,
    );
    if page_group_kind == PageGroupKind::Permanent {
        block_on(storage_backend_adapter.write_entry(
            StorageItemTemporary::Commit(StorageItemTemporaryCommit { link }),
            |_location| {},
        ))
        .unwrap();
    }

    (log_end.next_sequence_number, page_offset, link)
}

/// Permanent storage item that [`StorageItemPermanent`] doesn't have, as if it was written by a
/// different version of the code
///
/// [`StorageItemPermanent`]: crate::page_group::permanent::StorageItemPermanent
#[derive(Debug)]
struct UnknownPermanentStorageItem;

impl StorageItem for UnknownPermanentStorageItem {
    fn write_fields<Writer>(&self, _writer: &mut Writer) -> Result<u8, Writer::Error>
    where
        Writer: FieldsWriter,
    {
        // Not a variant of permanent storage items
        Ok(u8::MAX / 2)
    }

    fn read_fields(_variant: u8, _reader: &mut FieldsReader<'_>) -> Result<Self, StorageItemError> {
        panic!("Only written in tests");
    }
}

#[test]
fn storage_item_that_continues_the_log_but_cannot_be_decoded_is_an_error() {
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(2 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    // Follows the chain parameters
    assert_matches!(
        write_storage_item_after_log_end(
            &mut storage_backend_adapter,
            PageGroupKind::Permanent,
            UnknownPermanentStorageItem
        ),
        (2, 2, _)
    );
    drop(storage_backend_adapter);

    assert_matches!(
        open_database_with_options(database_options(&storage_backend)),
        Err(ClientDatabaseError::InvalidLogEntry {
            sequence_number: 2,
            page_offset: 2,
        })
    );
}

#[test]
fn invalid_storage_items_that_continue_the_log_are_an_error() {
    let invalid_storage_items: [fn(
        &mut StorageBackendAdapter<MemoryStorageBackend>,
    ) -> StorageItemTemporary; _] = [
        // Next page group entry that names a page group beyond the storage backend
        |_storage_backend_adapter| {
            StorageItemTemporary::NextPageGroup(StorageItemNextPageGroup {
                page_group_index: 5,
            })
        },
        // Page group header in the middle of a page group
        |storage_backend_adapter| {
            let (container, _previous_link) = read_page_group_header(
                &storage_backend_adapter.storage_backend,
                storage_backend_adapter.database_parameters.page_group_size,
            );
            StorageItemTemporary::PageGroupHeader(container.storage_item)
        },
        // Storage item in the last page of a page group, which is left for a next page group entry
        |storage_backend_adapter| {
            write_segment_headers(storage_backend_adapter, vec![segment_header(0)]);
            StorageItemTemporary::SegmentHeaders(StorageItemSlice {
                entries: vec![segment_header(1)],
            })
        },
    ];
    let page_group_size = NonZeroU32::new(4).unwrap();
    for (index, invalid_storage_item) in invalid_storage_items.into_iter().enumerate() {
        let storage_backend =
            MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
        let (mut storage_backend_adapter, _storage_items) =
            open_storage_backend_adapter(&storage_backend);
        let invalid_storage_item = invalid_storage_item(&mut storage_backend_adapter);
        let (sequence_number, page_offset, _link) = write_storage_item_after_log_end(
            &mut storage_backend_adapter,
            PageGroupKind::Temporary,
            invalid_storage_item,
        );
        drop(storage_backend_adapter);

        let result = open_database_with_options(database_options(&storage_backend));
        assert_matches!(
            result.err(),
            Some(ClientDatabaseError::InvalidLogEntry {
                sequence_number: error_sequence_number,
                page_offset: error_page_offset,
            }) if error_sequence_number == sequence_number && error_page_offset == page_offset,
            "Storage item {index}"
        );
    }
}

#[test]
fn page_group_that_does_not_start_with_a_header_is_an_error() {
    // The next page group entry of page group 1 names page group 2, which starts with a segment
    // header that continues the log
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(3 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(0)]);
    let (sequence_number, _page_offset, next_page_group_link) = write_storage_item_after_log_end(
        &mut storage_backend_adapter,
        PageGroupKind::Temporary,
        StorageItemTemporary::NextPageGroup(StorageItemNextPageGroup {
            page_group_index: 2,
        }),
    );
    drop(storage_backend_adapter);
    write_storage_item_at(
        &storage_backend,
        2 * page_group_size.get(),
        sequence_number + 1,
        StorageItemTemporary::SegmentHeaders(StorageItemSlice {
            entries: vec![segment_header(1)],
        }),
        next_page_group_link,
    );

    let result = open_database_with_options(database_options(&storage_backend));
    assert_matches!(
        result.err(),
        Some(ClientDatabaseError::InvalidLogEntry {
            sequence_number: error_sequence_number,
            page_offset: 8,
        }) if error_sequence_number == sequence_number + 1
    );
}

#[test]
fn page_group_in_the_logs_more_than_once_is_an_error() {
    // A next page group entry of the temporary log names page group 0 of the permanent log or page
    // group 1 of its own. The header there doesn't continue the log, but the page group is listed
    // twice.
    let page_group_size = NonZeroU32::new(4).unwrap();
    for page_group_index in [0, 1] {
        let storage_backend =
            MemoryStorageBackend::with_size(3 * page_group_size.get(), page_group_size);
        let (mut storage_backend_adapter, _storage_items) =
            open_storage_backend_adapter(&storage_backend);
        write_storage_item_after_log_end(
            &mut storage_backend_adapter,
            PageGroupKind::Temporary,
            StorageItemTemporary::NextPageGroup(StorageItemNextPageGroup { page_group_index }),
        );
        drop(storage_backend_adapter);

        let result = open_database_with_options(database_options(&storage_backend));
        assert_matches!(
            result.err(),
            Some(ClientDatabaseError::PageGroupUsedMoreThanOnce {
                page_group_index: error_page_group_index,
            }) if error_page_group_index == page_group_index,
            "Page group {page_group_index}"
        );
    }
}

#[test]
fn page_groups_of_three_pages_hold_storage_items_of_one_page() {
    // Every page group of three pages holds a page group header, a storage item of one page and a
    // next page group entry. Page group 1 holds the commit of the chain parameters.
    let page_group_size = NonZeroU32::new(3).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(4 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    for local_segment_index in 0..2 {
        write_segment_headers(
            &mut storage_backend_adapter,
            vec![segment_header(local_segment_index)],
        );
    }
    drop(storage_backend_adapter);

    let (storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, single_segment_headers(&[(7, 0), (10, 1)]));
    assert!(storage_backend_adapter.free_page_groups.is_empty());
}

#[test]
fn page_group_header_that_does_not_continue_the_log_or_is_foreign_ends_the_log() {
    // The header of page group 2, which the log continues in, gets a different sequence number,
    // database ID, database version, page group size or page group kind, as if it was left there
    // by another database. The header still links to the next page group entry, the log ends
    // there and writing continues in page group 2 with a new header.
    let modifications: [fn(&mut StorageItemContainer<StorageItemTemporaryPageGroupHeader>); _] = [
        |container| {
            container.sequence_number += 1;
        },
        |container| {
            container.storage_item.prefix.database_id = DatabaseId::new([1; _]);
        },
        |container| {
            container.storage_item.prefix.database_version += 1;
        },
        |container| {
            container.storage_item.prefix.page_group_size *= 2;
        },
        // A permanent header where the temporary log continues ends the log once its prefix is
        // read, without its temporary part being decoded
        |container| {
            container.storage_item.prefix.page_group_kind = PageGroupKind::Permanent;
        },
    ];
    for (index, modify) in modifications.into_iter().enumerate() {
        let page_group_size = NonZeroU32::new(4).unwrap();
        let storage_backend =
            MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
        let (mut storage_backend_adapter, _storage_items) =
            open_storage_backend_adapter(&storage_backend);
        for local_segment_index in 0..3 {
            write_segment_headers(
                &mut storage_backend_adapter,
                vec![segment_header(local_segment_index)],
            );
        }
        drop(storage_backend_adapter);
        let page_offset = 2 * page_group_size.get();
        let (expected_container, _previous_link) =
            read_page_group_header(&storage_backend, page_offset);
        modify_page_group_header(&storage_backend, page_offset, modify);

        let (mut storage_backend_adapter, storage_items) =
            open_storage_backend_adapter(&storage_backend);
        assert_eq!(
            storage_items,
            single_segment_headers(&[(6, 0)]),
            "Modification {index}"
        );
        assert_eq!(
            storage_backend_adapter.free_page_groups,
            [3, 4],
            "Modification {index}"
        );
        assert_eq!(
            write_segment_headers(&mut storage_backend_adapter, vec![segment_header(100)]),
            WriteLocation {
                page_offset: 9,
                num_pages: 1,
            },
            "Modification {index}"
        );
        drop(storage_backend_adapter);

        // A new header was written, which only differs in its nonce
        let (container, _previous_link) = read_page_group_header(&storage_backend, page_offset);
        assert_eq!(
            container.sequence_number, expected_container.sequence_number,
            "Modification {index}"
        );
        assert_eq!(
            StorageItemTemporaryPageGroupHeader {
                prefix: PageGroupHeaderPrefix {
                    nonce: expected_container.storage_item.prefix.nonce,
                    ..container.storage_item.prefix
                },
                ..container.storage_item
            },
            expected_container.storage_item,
            "Modification {index}"
        );
    }
}

/// Storage backend with five page groups of 4 pages, into which storage items with segment headers
/// `local_segment_indices` were written, one segment header per storage item, and `lost_write` of
/// these writes was lost while the rest reached the pages, as if the process was killed while the
/// writes were in flight.
///
/// A storage item with a page group header in front of it is a single write, so storage items are
/// written at these page offsets (`H` is the page group header, `C` is the commit of the chain
/// parameters, `N` is the next page group entry):
///
/// page group 1: H, C, 0 (write 0), N (write 1)
/// page group 2: H, 1 (write 2), 2 (write 3), N (write 4)
/// page group 3: H, 3 (write 5), 4 (write 6), N (write 7)
fn storage_backend_with_lost_write(
    local_segment_indices: Range<u64>,
    lost_write: usize,
) -> MemoryStorageBackend {
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    storage_backend.fail_write(lost_write, Fault::Tear { num_pages: 0 });
    for local_segment_index in local_segment_indices {
        write_segment_headers(
            &mut storage_backend_adapter,
            vec![segment_header(local_segment_index)],
        );
    }

    storage_backend
}

/// Page offsets and segment headers of storage items with a single segment header each, like the
/// ones returned by [`open_storage_backend_adapter()`]
fn single_segment_headers(storage_items: &[(u32, u64)]) -> Vec<(u32, Vec<SegmentHeader>)> {
    storage_items
        .iter()
        .map(|&(page_offset, local_segment_index)| {
            (page_offset, vec![segment_header(local_segment_index)])
        })
        .collect()
}

#[test]
fn log_ends_at_lost_next_page_group_entry() {
    // The write of the next page group entry of page group 1 is lost, while page group 2 with
    // segment headers 1 and 2 reaches the pages
    let storage_backend = storage_backend_with_lost_write(0..5, 1);

    let (storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, single_segment_headers(&[(6, 0)]));
    assert_eq!(storage_backend_adapter.free_page_groups, [2, 3, 4]);
}

#[test]
fn log_ends_at_write_lost_while_later_writes_are_in_flight() {
    // The write of the next page group entry of page group 1 is lost, while page group 2 with
    // segment headers 1 and 2 reaches the pages, but storage items are written to the write buffer
    // and all writes are in flight at once
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
    // More write buffer entries than writes, so no write has to finish before the next one
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter_with_write_buffer_size(&storage_backend, 16);
    storage_backend.hold_writes();
    storage_backend.fail_write(1, Fault::Tear { num_pages: 0 });
    for local_segment_index in 0..5 {
        write_segment_headers(
            &mut storage_backend_adapter,
            vec![segment_header(local_segment_index)],
        );
    }
    storage_backend.release_writes();
    drop(storage_backend_adapter);

    let (storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, single_segment_headers(&[(6, 0)]));
    assert_eq!(storage_backend_adapter.free_page_groups, [2, 3, 4]);
}

#[test]
fn write_dropped_while_waiting_for_a_write_buffer_entry_leaves_no_gap() {
    // The only write buffer entry is occupied by the write of segment header 0, which is held
    // back, while the write of segment header 1 is dropped
    let page_group_size = NonZeroU32::new(5).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(2 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter_with_write_buffer_size(&storage_backend, 1);
    storage_backend.hold_writes();
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(0)]);
    assert!(
        storage_backend_adapter
            .write_storage_item(StorageItemTemporary::SegmentHeaders(StorageItemSlice {
                entries: vec![segment_header(1)],
            }))
            .now_or_never()
            .is_none()
    );
    storage_backend.release_writes();
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(2)]);
    drop(storage_backend_adapter);

    let (_storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, single_segment_headers(&[(7, 0), (8, 2)]));
}

#[test]
fn write_dropped_after_next_page_group_entry_continues_in_the_next_page_group() {
    // The next page group entry of page group 1 is submitted, but held back, and the write of
    // segment header 1 is dropped before it is submitted into page group 2: either while waiting
    // for the entry to be written without write buffer entries, or while waiting for the only
    // write buffer entry, which the entry occupies. The next storage item is written into page
    // group 2 with its header in front.
    for write_buffer_size in [0, 1] {
        let page_group_size = NonZeroU32::new(4).unwrap();
        let storage_backend =
            MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
        let (mut storage_backend_adapter, _storage_items) =
            open_storage_backend_adapter_with_write_buffer_size(
                &storage_backend,
                write_buffer_size,
            );
        write_segment_headers(&mut storage_backend_adapter, vec![segment_header(0)]);
        storage_backend.hold_writes();
        assert!(
            storage_backend_adapter
                .write_storage_item(StorageItemTemporary::SegmentHeaders(StorageItemSlice {
                    entries: vec![segment_header(1)],
                }))
                .now_or_never()
                .is_none(),
            "Write buffer size {write_buffer_size}"
        );
        storage_backend.release_writes();
        assert_eq!(
            write_segment_headers(&mut storage_backend_adapter, vec![segment_header(2)]),
            WriteLocation {
                page_offset: 9,
                num_pages: 1,
            },
            "Write buffer size {write_buffer_size}"
        );
        drop(storage_backend_adapter);

        let (storage_backend_adapter, storage_items) =
            open_storage_backend_adapter(&storage_backend);
        assert_eq!(
            storage_items,
            single_segment_headers(&[(6, 0), (9, 2)]),
            "Write buffer size {write_buffer_size}"
        );
        assert_eq!(
            storage_backend_adapter.free_page_groups,
            [3, 4],
            "Write buffer size {write_buffer_size}"
        );
    }
}

#[test]
fn log_starts_with_its_first_page_group() {
    // The write of page group 1 with its header and the commit of the chain parameters is lost, so
    // page group 2 can't continue the log, even though its storage items reached the pages
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
    storage_backend.fail_write(1, Fault::Tear { num_pages: 0 });
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    for local_segment_index in 0..5 {
        write_segment_headers(
            &mut storage_backend_adapter,
            vec![segment_header(local_segment_index)],
        );
    }
    drop(storage_backend_adapter);

    let (storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, []);
    assert_eq!(storage_backend_adapter.free_page_groups, [2, 3, 4]);
}

#[test]
fn temporary_storage_item_in_front_of_the_chain_parameters_is_an_error() {
    // Segment header 0 is written without chain parameters, which the database never does
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(3 * page_group_size.get(), page_group_size);
    let mut storage_backend_adapter = block_on(StorageBackendAdapter::open(
        0,
        |_storage_item| Ok(()),
        storage_backend.clone(),
    ))
    .unwrap();
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(0)]);
    drop(storage_backend_adapter);

    assert_matches!(
        open_database_with_options(database_options(&storage_backend)),
        Err(ClientDatabaseError::TemporaryStorageItemBeforeChainParameters { page_offset: 5 })
    );
}

#[test]
fn writes_continue_at_the_end_of_the_log() {
    // The write of segment header 2 is lost, so the log ends before it, and the next page group
    // entry after it doesn't continue the log even once a storage item is written in its place,
    // since it links to segment header 2, which is not the storage item written there
    let storage_backend = storage_backend_with_lost_write(0..5, 3);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    assert_eq!(
        write_segment_headers(&mut storage_backend_adapter, vec![segment_header(100)]),
        WriteLocation {
            page_offset: 10,
            num_pages: 1,
        }
    );
    drop(storage_backend_adapter);

    let (storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(
        storage_items,
        single_segment_headers(&[(6, 0), (9, 1), (10, 100)])
    );
    assert_eq!(storage_backend_adapter.free_page_groups, [3, 4]);
}

#[test]
#[cfg_attr(miri, ignore = "Reopening is safe code, too slow under Miri")]
fn stale_entry_right_after_the_end_of_the_log_is_overwritten() {
    // In the log of each page group kind, the write of storage item `A` is lost, while the "next
    // page group" entry `N` after it and page group 2 reach the pages. `A` is written again after
    // reopening, so after reopening again `N` is right after the end of the log, linking to the
    // lost `A`. The next storage item `C` doesn't fit, so a new next page group entry is written
    // in place of `N` rather than after it, and page group 2 is reused (`H` is the page group
    // header, `X` is the chain parameters, `B` is the storage item after `N`):
    //
    // first page group: H, X, A, N
    // page group 2:     H, B (left from before the first reopening), then H, C
    //
    // In the temporary log, `X` is the commit of the chain parameters.
    for page_group_kind in [PageGroupKind::Permanent, PageGroupKind::Temporary] {
        let page_group_size = NonZeroU32::new(4).unwrap();
        let storage_backend =
            MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
        let page_offsets = || match page_group_kind {
            PageGroupKind::Permanent => permanent_page_offsets(&storage_backend),
            PageGroupKind::Temporary => open_storage_backend_adapter(&storage_backend)
                .1
                .into_iter()
                .map(|(page_offset, _segment_headers)| page_offset)
                .collect(),
        };
        let a_page_offset = page_group_kind.first_page_group_index() * page_group_size.get() + 2;
        // The chain parameters are in front of `A` in the permanent log
        let page_offsets_in_front = match page_group_kind {
            PageGroupKind::Permanent => vec![1],
            PageGroupKind::Temporary => vec![],
        };

        let (mut storage_backend_adapter, _storage_items) =
            open_storage_backend_adapter(&storage_backend);
        storage_backend.fail_write(0, Fault::Tear { num_pages: 0 });
        for _ in 0..2 {
            write_one_page_storage_item(&mut storage_backend_adapter, page_group_kind);
        }
        drop(storage_backend_adapter);

        let (mut storage_backend_adapter, _storage_items) =
            open_storage_backend_adapter(&storage_backend);
        write_one_page_storage_item(&mut storage_backend_adapter, page_group_kind);
        drop(storage_backend_adapter);
        assert_eq!(
            page_offsets(),
            [page_offsets_in_front.as_slice(), &[a_page_offset]].concat(),
            "{page_group_kind:?}"
        );

        let (mut storage_backend_adapter, _storage_items) =
            open_storage_backend_adapter(&storage_backend);
        assert_eq!(
            storage_backend_adapter.free_page_groups,
            [2, 3, 4],
            "{page_group_kind:?}"
        );
        assert_eq!(
            write_one_page_storage_item(&mut storage_backend_adapter, page_group_kind),
            WriteLocation {
                page_offset: 9,
                num_pages: 1,
            },
            "{page_group_kind:?}"
        );
        drop(storage_backend_adapter);

        assert_eq!(
            page_offsets(),
            [page_offsets_in_front.as_slice(), &[a_page_offset, 9]].concat(),
            "{page_group_kind:?}"
        );
    }
}

#[test]
fn page_group_whose_header_was_not_written_again_does_not_continue_the_log() {
    // The write of segment header 0 is lost, while the next page group entry `N1` after it and
    // page group 2 with segment headers 1 and 2 reach the pages. After reopening, segment headers
    // 0 and 1 are written again, with a new next page group entry `N2` that names page group 2
    // again, but the write of page group 2 with its new header is lost. The old header of page
    // group 2 has the next sequence number, but links to `N1` rather than `N2`, so neither it nor
    // the storage items after it are accepted.
    let storage_backend = storage_backend_with_lost_write(0..4, 0);
    let (mut storage_backend_adapter, storage_items) =
        open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, []);
    storage_backend.fail_write(2, Fault::Tear { num_pages: 0 });
    for local_segment_index in 0..=1 {
        write_segment_headers(
            &mut storage_backend_adapter,
            vec![segment_header(local_segment_index)],
        );
    }
    drop(storage_backend_adapter);

    let (mut storage_backend_adapter, storage_items) =
        open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, single_segment_headers(&[(6, 0)]));
    assert_eq!(storage_backend_adapter.free_page_groups, [3, 4]);
    assert_eq!(
        write_segment_headers(&mut storage_backend_adapter, vec![segment_header(100)]),
        WriteLocation {
            page_offset: 9,
            num_pages: 1,
        }
    );
    drop(storage_backend_adapter);

    let (_storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, single_segment_headers(&[(6, 0), (9, 100)]));
}

#[test]
fn log_follows_next_page_group_entries_rather_than_page_offsets() {
    // Only the header of page group 3 reaches the pages from the write of the commit of the second
    // chain parameters, so they are not committed and page group 2, which the permanent log moved
    // to for them, is free after reopening. The temporary log continues in page group 3 and takes
    // page group 2 after that (`H` is the page group header, `C` is the commit of chain parameters,
    // `N` is the next page group entry):
    //
    // page group 0: H, chain parameters, chain parameters, N
    // page group 1: H, C, C, N
    // page group 2: H, chain parameters (not committed), then H, segment header 2
    // page group 3: H, segment header 0, segment header 1, N
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    // Writes are the first chain parameters, their commit, then a next page group entry and page
    // group 2 with the second chain parameters, and a next page group entry and page group 3 with
    // their commit
    storage_backend.fail_write(5, Fault::Tear { num_pages: 1 });
    for _ in 0..2 {
        write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent);
    }
    drop(storage_backend_adapter);

    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_backend_adapter.free_page_groups, [2, 4]);
    for local_segment_index in 0..3 {
        write_segment_headers(
            &mut storage_backend_adapter,
            vec![segment_header(local_segment_index)],
        );
    }
    drop(storage_backend_adapter);

    let (storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(
        storage_items,
        single_segment_headers(&[(13, 0), (14, 1), (9, 2)])
    );
    assert_eq!(permanent_page_offsets(&storage_backend), [1, 2]);
    assert_eq!(storage_backend_adapter.free_page_groups, [4]);
}

#[test]
fn storage_items_left_in_reused_page_group_are_not_accepted() {
    // The write of page group 2 with its header and segment header 1 is lost, while segment header
    // 2 and the next page group entry after it reach the pages. After reopening, page group 2
    // is reused for the same storage item, but with a new page group header, so segment header 2
    // links to a storage item that is not in front of it.
    let storage_backend = storage_backend_with_lost_write(0..5, 2);
    let (mut storage_backend_adapter, storage_items) =
        open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, single_segment_headers(&[(6, 0)]));
    assert_eq!(storage_backend_adapter.free_page_groups, [3, 4]);
    assert_eq!(
        write_segment_headers(&mut storage_backend_adapter, vec![segment_header(1)]),
        WriteLocation {
            page_offset: 9,
            num_pages: 1,
        }
    );
    drop(storage_backend_adapter);

    let (_storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, single_segment_headers(&[(6, 0), (9, 1)]));
}

#[test]
fn free_page_groups_are_reused_oldest_first() {
    // Free page groups 2 to 7 start with these headers, none of which is on a log, `n` being the
    // next sequence number of the temporary log:
    //
    // page group 2: temporary header with sequence number `n`, left from a tail of the log that
    //               was cut off after a crash
    // page group 3: permanent header
    // page group 4: temporary header with sequence number `n - 1`
    // page group 5: temporary header with sequence number `n - 2`
    // page group 6: temporary header of another database with sequence number `1`
    // page group 7: nothing, never used
    //
    // Page groups without a temporary header of the database or with one left from a cut-off tail
    // are reused first in index order, then the rest in the order of the sequence numbers of their
    // headers.
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(8 * page_group_size.get(), page_group_size);
    let (storage_backend_adapter, _storage_items) = open_storage_backend_adapter(&storage_backend);
    let database_parameters = storage_backend_adapter.database_parameters;
    let next_sequence_number =
        storage_backend_adapter.log_ends[PageGroupKind::Temporary].next_sequence_number;
    drop(storage_backend_adapter);
    let other_database_parameters = DatabaseParameters {
        database_id: DatabaseId::new([1; _]),
        ..database_parameters
    };
    for (page_group_index, database_parameters, page_group_kind, sequence_number) in [
        (
            2,
            database_parameters,
            PageGroupKind::Temporary,
            next_sequence_number,
        ),
        (3, database_parameters, PageGroupKind::Permanent, 0),
        (
            4,
            database_parameters,
            PageGroupKind::Temporary,
            next_sequence_number - 1,
        ),
        (
            5,
            database_parameters,
            PageGroupKind::Temporary,
            next_sequence_number - 2,
        ),
        (6, other_database_parameters, PageGroupKind::Temporary, 1),
    ] {
        write_page_group_header_at(
            &storage_backend,
            page_group_index * page_group_size.get(),
            sequence_number,
            page_group_header(
                PageGroupHeaderPrefix::new(database_parameters, page_group_kind).unwrap(),
            ),
            StorageItemLink::NONE,
        );
    }

    // Page group 1 has space for one segment header after the commit of the chain parameters, the
    // others for two
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    let num_writes_before = storage_backend.writes().len();
    for local_segment_index in 0..12 {
        write_segment_headers(
            &mut storage_backend_adapter,
            vec![segment_header(local_segment_index)],
        );
    }
    let mut page_group_indices = storage_backend
        .writes()
        .split_off(num_writes_before)
        .into_iter()
        .map(|(page_offset, _num_pages)| page_offset / page_group_size)
        .collect::<Vec<_>>();
    page_group_indices.dedup();
    assert_eq!(page_group_indices, [1, 2, 3, 6, 7, 5, 4]);
}

/// Write a block storage item with empty contents, which the storage backend adapter doesn't
/// decode, and return its write location
fn write_block(
    storage_backend_adapter: &mut StorageBackendAdapter<MemoryStorageBackend>,
) -> WriteLocation {
    block_on(
        storage_backend_adapter.write_storage_item(StorageItemTemporary::Block(
            StorageItemTemporaryBlock {
                header: SharedAlignedBuffer::EMPTY,
                body: SharedAlignedBuffer::EMPTY,
                mmr_with_block: Arc::new(BlockMerkleMountainRange::new()),
                system_contract_states: [].into_iter().collect(),
            },
        )),
    )
    .unwrap()
}

/// Write block `X`, segment header `S`, blocks `W` and `Y` and segment headers `T` and `U` into a
/// storage backend with 7 page groups of 5 pages, with the base block set to `Y`, or to `T` without
/// `base_block_is_block`, before `U` is written (`H` is the page group header, `C` is the commit of
/// the chain parameters, `N` is the next page group entry):
///
/// page group 1: H, C, X, S, N
/// page group 2: H, W, Y, T, N
/// page group 3: H (records the base block, frees page group 1), U
///
/// Returns the storage backend and free page groups.
fn write_with_base_block(base_block_is_block: bool) -> (MemoryStorageBackend, VecDeque<u32>) {
    let page_group_size = NonZeroU32::new(5).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(7 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    write_block(&mut storage_backend_adapter);
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(0)]);
    write_block(&mut storage_backend_adapter);
    let y_location = write_block(&mut storage_backend_adapter);
    let t_location = write_segment_headers(&mut storage_backend_adapter, vec![segment_header(1)]);
    storage_backend_adapter.set_base_block(if base_block_is_block {
        y_location.page_offset
    } else {
        t_location.page_offset
    });
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(2)]);

    (
        storage_backend,
        storage_backend_adapter.free_page_groups.clone(),
    )
}

/// Open a storage backend adapter on `storage_backend` and return page offsets of temporary
/// storage items in the order they are replayed and free page groups
fn replay_temporary_page_offsets(
    storage_backend: &MemoryStorageBackend,
) -> Result<(Vec<u32>, VecDeque<u32>), ClientDatabaseError> {
    let mut page_offsets = Vec::new();
    let storage_backend_adapter = block_on(StorageBackendAdapter::open(
        0,
        |storage_item| {
            match storage_item {
                ReplayedStorageItem::Start { has_base_block: _ } => page_offsets.clear(),
                ReplayedStorageItem::Permanent(_arg) => {}
                ReplayedStorageItem::Temporary(arg) => page_offsets.push(arg.page_offset),
            }
            Ok(())
        },
        storage_backend.clone(),
    ))?;

    Ok((page_offsets, storage_backend_adapter.free_page_groups))
}

#[test]
fn page_groups_in_front_of_the_base_block_are_freed_and_not_replayed() {
    // Page group 1 is freed after the never used page groups, which are reused first, also after
    // reopening. Replay starts after the header of page group 2 and skips `W` in front of `Y`.
    let (storage_backend, free_page_groups) = write_with_base_block(true);
    assert_eq!(free_page_groups, [4, 5, 6, 1]);
    assert_eq!(
        replay_temporary_page_offsets(&storage_backend).unwrap(),
        (vec![12, 13, 16], VecDeque::from([4, 5, 6, 1]))
    );
}

#[test]
fn page_group_header_whose_base_block_is_not_a_block_is_not_where_replay_starts() {
    // The base block recorded in the header of page group 3 is not a block, so replay starts at
    // the header of page group 1 instead, which is not free after reopening
    let (storage_backend, _free_page_groups) = write_with_base_block(false);
    assert_eq!(
        replay_temporary_page_offsets(&storage_backend).unwrap(),
        (vec![7, 8, 11, 12, 13, 16], VecDeque::from([4, 5, 6]))
    );
}

#[test]
fn database_whose_temporary_log_can_not_start_anywhere_starts_empty() {
    // `Y` is corrupted, so replay can't start at the base block recorded in the header of page
    // group 3, and page group 1 has a permanent header or its header is corrupted, as if it was
    // reused before the writes in front of the header that freed it reached the disk. The database
    // starts empty like a new one, with all page groups but the first ones of both logs free: the
    // chain parameters are written again, and a block the same as `X` is written where `X` is.
    // `S` and storage items after it don't continue the temporary log after reopening, since the
    // new header of page group 1 and storage items after it carry new random values.
    for is_permanent in [true, false] {
        let (storage_backend, _free_page_groups) = write_with_base_block(true);
        storage_backend.flip_byte(12, 0);
        if is_permanent {
            modify_page_group_header(&storage_backend, 5, |container| {
                container.storage_item.prefix.page_group_kind = PageGroupKind::Permanent;
            });
        } else {
            storage_backend.flip_byte(5, 0);
        }

        let (mut storage_backend_adapter, storage_items) =
            open_storage_backend_adapter(&storage_backend);
        assert_eq!(storage_items, [], "Permanent header {is_permanent}");
        assert_eq!(storage_backend_adapter.free_page_groups, [2, 3, 4, 5, 6]);
        assert_eq!(write_block(&mut storage_backend_adapter).page_offset, 7);
        drop(storage_backend_adapter);

        assert_eq!(permanent_page_offsets(&storage_backend), [1]);
        assert_eq!(
            replay_temporary_page_offsets(&storage_backend).unwrap(),
            (vec![7], VecDeque::from([2, 3, 4, 5, 6])),
            "Permanent header {is_permanent}"
        );
    }
}

#[test]
fn reads_of_a_reused_location_are_served_from_the_newest_write() {
    // Page group 1 is freed and reused while the write of segment header `0` is still in the write
    // buffer, and segment header `3` is written at the same location (`H` is the page group
    // header, `C` is the commit of the chain parameters, `N` is the next page group entry):
    //
    // page group 1: H, C, segment header 0, N
    // page group 2: H, X, segment header 1, N
    // page group 3: H (records `X` as the base block, frees page group 1), segment header 2, Y, N
    // page group 1: H, Z, segment header 3
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(4 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter_with_write_buffer_size(&storage_backend, 16);
    let location = write_segment_headers(&mut storage_backend_adapter, vec![segment_header(0)]);
    let x_location = write_block(&mut storage_backend_adapter);
    storage_backend_adapter.set_base_block(x_location.page_offset);
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(1)]);
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(2)]);
    write_block(&mut storage_backend_adapter);
    write_block(&mut storage_backend_adapter);
    assert_eq!(
        write_segment_headers(&mut storage_backend_adapter, vec![segment_header(3)]),
        location
    );

    let StorageItemTemporary::SegmentHeaders(storage_item) =
        block_on(storage_backend_adapter.read_storage_item(location)).unwrap()
    else {
        panic!("Segment headers were written");
    };
    assert_eq!(storage_item.entries, [segment_header(3)]);
}

#[test]
fn writes_are_refused_once_there_is_no_free_page_group() {
    // Page groups 1 and 2 hold the commit of the chain parameters and three storage items of one
    // page, the fourth one needs a next page group entry, which isn't written without a free page
    // group to name
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(3 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    for local_segment_index in 0..3 {
        write_segment_headers(
            &mut storage_backend_adapter,
            vec![segment_header(local_segment_index)],
        );
    }
    let num_writes = storage_backend.writes().len();
    let result = block_on(storage_backend_adapter.write_storage_item(
        StorageItemTemporary::SegmentHeaders(StorageItemSlice {
            entries: vec![segment_header(3)],
        }),
    ));
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::StorageFull);
    assert_eq!(storage_backend.writes().len(), num_writes);
    drop(storage_backend_adapter);

    let (_storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(
        storage_items,
        single_segment_headers(&[(6, 0), (9, 1), (10, 2)])
    );
}

#[test]
fn storage_items_from_before_forced_formatting_are_not_accepted() {
    // The storage item after the chain parameters would be an error if it was read
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(2 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    write_storage_item_after_log_end(
        &mut storage_backend_adapter,
        PageGroupKind::Permanent,
        UnknownPermanentStorageItem,
    );
    drop(storage_backend_adapter);

    block_on(ClientDatabase::<OwnedBeaconChainBlock, _>::format(
        &storage_backend,
        ClientDatabaseFormatOptions {
            page_group_size,
            force: true,
        },
    ))
    .unwrap();

    open_database(&storage_backend);
}

#[test]
fn storage_item_that_links_to_the_last_one_out_of_sequence_ends_the_log() {
    // Segment header 0 links to the commit of the chain parameters in front of it, but skips
    // sequence numbers
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(2 * page_group_size.get(), page_group_size);
    let (storage_backend_adapter, _storage_items) = open_storage_backend_adapter(&storage_backend);
    let previous_link = storage_backend_adapter.log_ends[PageGroupKind::Temporary].last_link;
    drop(storage_backend_adapter);
    write_storage_item_at(
        &storage_backend,
        6,
        5,
        StorageItemTemporary::SegmentHeaders(StorageItemSlice {
            entries: vec![segment_header(0)],
        }),
        previous_link,
    );

    let (_storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, []);
}

/// Links of permanent storage items in the log of the database on `storage_backend`, whether they
/// are committed or not, and storage items of its temporary log: the link of a commit or `None`
/// for anything else
fn read_logs(
    storage_backend: &MemoryStorageBackend,
) -> (Vec<StorageItemLink>, Vec<Option<StorageItemLink>>) {
    let mut permanent_log_stream =
        block_on(LogStream::<_, StorageItemPermanent>::new(storage_backend)).unwrap();
    let mut permanent_links = Vec::new();
    while let Some((_arg, link)) = block_on(permanent_log_stream.next()).unwrap() {
        permanent_links.push(link);
    }
    let mut temporary_log_stream = block_on(LogStream::<_, StorageItemTemporary>::new(
        &permanent_log_stream,
    ))
    .unwrap();
    let mut temporary_storage_items = Vec::new();
    while let Some((arg, _link)) = block_on(temporary_log_stream.next()).unwrap() {
        temporary_storage_items.push(
            if let StorageItemTemporary::Commit(commit) = arg.storage_item {
                Some(commit.link)
            } else {
                None
            },
        );
    }

    (permanent_links, temporary_storage_items)
}

#[test]
fn write_dropped_after_permanent_next_page_group_entry_leaves_nothing_to_commit() {
    // The permanent next page group entry in front of chain parameters `B` is submitted, but held
    // back, and the write of `B` is dropped before it is submitted into page group 2: either while
    // waiting for the entry to be written without write buffer entries, or while waiting for the
    // only write buffer entry, which the entry occupies. Nothing is committed after chain
    // parameters `A`, and the temporary log continues in page group 3, since the permanent log took
    // page group 2 (`H` is the page group header, `C` is a commit, `N` is the next page group
    // entry):
    //
    // page group 0: H, first chain parameters, A, N
    // page group 1: H, C (first chain parameters), C (A), N
    // page group 3: H, segment header 0
    for write_buffer_size in [0, 1] {
        let page_group_size = NonZeroU32::new(4).unwrap();
        let storage_backend =
            MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
        let (mut storage_backend_adapter, _storage_items) =
            open_storage_backend_adapter_with_write_buffer_size(
                &storage_backend,
                write_buffer_size,
            );
        write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent);
        storage_backend.hold_writes();
        assert!(
            storage_backend_adapter
                .write_storage_item(StorageItemPermanent::ChainParameters(*CHAIN_PARAMETERS))
                .now_or_never()
                .is_none(),
            "Write buffer size {write_buffer_size}"
        );
        storage_backend.release_writes();
        assert_eq!(
            write_segment_headers(&mut storage_backend_adapter, vec![segment_header(0)]),
            WriteLocation {
                page_offset: 13,
                num_pages: 1,
            },
            "Write buffer size {write_buffer_size}"
        );
        drop(storage_backend_adapter);

        let (storage_backend_adapter, storage_items) =
            open_storage_backend_adapter(&storage_backend);
        assert_eq!(
            storage_items,
            single_segment_headers(&[(13, 0)]),
            "Write buffer size {write_buffer_size}"
        );
        assert_eq!(
            storage_backend_adapter.free_page_groups,
            [2, 4],
            "Write buffer size {write_buffer_size}"
        );
        assert_eq!(
            permanent_page_offsets(&storage_backend),
            [1, 2],
            "Write buffer size {write_buffer_size}"
        );
    }
}

#[test]
fn every_permanent_storage_item_is_followed_by_its_commit() {
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent);
    write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Temporary);
    write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent);
    drop(storage_backend_adapter);

    let (permanent_links, temporary_storage_items) = read_logs(&storage_backend);
    assert_eq!(permanent_links.len(), 3);
    assert_eq!(
        temporary_storage_items,
        [
            Some(permanent_links[0]),
            Some(permanent_links[1]),
            None,
            Some(permanent_links[2])
        ]
    );
}

#[test]
fn temporary_page_group_headers_record_the_last_committed_permanent_storage_item() {
    // Chain parameters `A` and `B` follow the first chain parameters, the commit of `B` is written
    // in the same write as the header in front of it (`H` is the page group header, `C` is a
    // commit, `N` is the next page group entry, `S` is a segment header):
    //
    // page group 1: H (nothing committed), C (first chain parameters), C (A), N
    // page group 2: H (A), S, S, N
    // page group 4: H (A), C (B), S, N
    // page group 5: H (B), S
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(6 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent);
    for _ in 0..2 {
        write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Temporary);
    }
    write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent);
    for _ in 0..2 {
        write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Temporary);
    }
    drop(storage_backend_adapter);

    let (permanent_links, _temporary_storage_items) = read_logs(&storage_backend);
    let committed_links = [1, 2, 4, 5].map(|page_group_index| {
        read_page_group_header(&storage_backend, page_group_index * page_group_size.get())
            .0
            .storage_item
            .committed_link
    });
    assert_eq!(
        committed_links,
        [
            StorageItemLink::NONE,
            permanent_links[1],
            permanent_links[1],
            permanent_links[2]
        ]
    );
}

#[test]
fn commit_of_a_lost_permanent_storage_item_ends_the_temporary_log() {
    // The write of chain parameters `P` is lost, while their commit and segment header 0 after it
    // reach the pages, so neither of them is accepted (`H` is the page group header, `C` is a
    // commit, `N` is the next page group entry):
    //
    // page group 1: H, C (first chain parameters), C (P), N
    // page group 2: H, segment header 0
    //
    // Segment headers 1 to 48 take two pages and don't fit in place of the commit of `P`, so a
    // next page group entry is written there and page group 2 is reused.
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    storage_backend.fail_write(0, Fault::Tear { num_pages: 0 });
    write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent);
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(0)]);
    drop(storage_backend_adapter);

    let (mut storage_backend_adapter, storage_items) =
        open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, []);
    assert_eq!(permanent_page_offsets(&storage_backend), [1]);
    assert_eq!(storage_backend_adapter.free_page_groups, [2, 3, 4]);
    let segment_headers = (1..=48).map(segment_header).collect::<Vec<_>>();
    assert_eq!(
        write_segment_headers(&mut storage_backend_adapter, segment_headers.clone()),
        WriteLocation {
            page_offset: 9,
            num_pages: 2,
        }
    );
    drop(storage_backend_adapter);

    let (_storage_backend_adapter, storage_items) = open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, [(9, segment_headers)]);
}

#[test]
fn commit_of_another_permanent_storage_item_ends_both_logs() {
    // The commit of chain parameters `A` is lost, so `A` is not committed and chain parameters `B`
    // are written in their place after reopening, between segment headers 0 and 1. The write of
    // `B` is lost, while their commit in page group 2 and segment header 1 reach the pages. The
    // commit takes `A`, which is not the permanent storage item it links to, so both logs end in
    // front of them and page group 2 is free. Chain parameters `D` are written in place of `A`
    // after reopening again.
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    storage_backend.fail_write(1, Fault::Tear { num_pages: 0 });
    write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent);
    drop(storage_backend_adapter);
    assert_eq!(permanent_page_offsets(&storage_backend), [1]);

    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    storage_backend.fail_write(1, Fault::Tear { num_pages: 0 });
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(0)]);
    assert_eq!(
        write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent),
        WriteLocation {
            page_offset: 2,
            num_pages: 1,
        }
    );
    write_segment_headers(&mut storage_backend_adapter, vec![segment_header(1)]);
    drop(storage_backend_adapter);

    let (mut storage_backend_adapter, storage_items) =
        open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_items, single_segment_headers(&[(6, 0)]));
    assert_eq!(storage_backend_adapter.free_page_groups, [2, 3, 4]);
    assert_eq!(
        write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent),
        WriteLocation {
            page_offset: 2,
            num_pages: 1,
        }
    );
    drop(storage_backend_adapter);

    assert_eq!(permanent_page_offsets(&storage_backend), [1, 2]);
}

#[test]
fn commit_of_a_permanent_storage_item_in_a_lost_page_group_ends_both_logs() {
    // Chain parameters `A` follow the first chain parameters. The write of page group 2 with its
    // header and chain parameters `B` is lost, while the commit of `B` in page group 3 reaches the
    // pages. The commit takes nothing, so both logs end in front of it, and page groups 2 and 3 are
    // free (`H` is the page group header, `C` is a commit, `N` is the next page group entry):
    //
    // page group 0: H, first chain parameters, A, N
    // page group 1: H, C (first chain parameters), C (A), N
    // page group 3: H, C (B)
    let page_group_size = NonZeroU32::new(4).unwrap();
    let storage_backend =
        MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent);
    // Page group 2 is written after the permanent next page group entry
    storage_backend.fail_write(1, Fault::Tear { num_pages: 0 });
    assert_eq!(
        write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent),
        WriteLocation {
            page_offset: 9,
            num_pages: 1,
        }
    );
    drop(storage_backend_adapter);

    let (mut storage_backend_adapter, _storage_items) =
        open_storage_backend_adapter(&storage_backend);
    assert_eq!(storage_backend_adapter.free_page_groups, [2, 3, 4]);
    assert_eq!(
        write_one_page_storage_item(&mut storage_backend_adapter, PageGroupKind::Permanent),
        WriteLocation {
            page_offset: 9,
            num_pages: 1,
        }
    );
    drop(storage_backend_adapter);

    assert_eq!(permanent_page_offsets(&storage_backend), [1, 2, 9]);
}

#[test]
fn commit_left_pending_by_a_dropped_future_is_written_first() {
    // The write of chain parameters is held back, and the future that writes them is dropped before
    // their commit is submitted: either while waiting for the chain parameters to be written
    // without write buffer entries, or while waiting for the only write buffer entry, which the
    // chain parameters occupy. The commit is written before segment header 0, which goes into page
    // group 2.
    for write_buffer_size in [0, 1] {
        let page_group_size = NonZeroU32::new(4).unwrap();
        let storage_backend =
            MemoryStorageBackend::with_size(5 * page_group_size.get(), page_group_size);
        let (mut storage_backend_adapter, _storage_items) =
            open_storage_backend_adapter_with_write_buffer_size(
                &storage_backend,
                write_buffer_size,
            );
        storage_backend.hold_writes();
        assert!(
            storage_backend_adapter
                .write_storage_item(StorageItemPermanent::ChainParameters(*CHAIN_PARAMETERS))
                .now_or_never()
                .is_none(),
            "Write buffer size {write_buffer_size}"
        );
        storage_backend.release_writes();
        write_segment_headers(&mut storage_backend_adapter, vec![segment_header(0)]);
        drop(storage_backend_adapter);

        let (_storage_backend_adapter, storage_items) =
            open_storage_backend_adapter(&storage_backend);
        assert_eq!(
            storage_items,
            single_segment_headers(&[(9, 0)]),
            "Write buffer size {write_buffer_size}"
        );
        assert_eq!(
            permanent_page_offsets(&storage_backend),
            [1, 2],
            "Write buffer size {write_buffer_size}"
        );
    }
}
