use crate::ClientDatabaseError;
use crate::page_group::next_page_group::StorageItemNextPageGroup;
use crate::page_group::page_group_header::{DatabaseParameters, PageGroupHeaderPrefix};
use crate::page_group::permanent::StorageItemPermanent;
use crate::page_group::temporary::StorageItemTemporary;
use crate::page_group::temporary::page_group_header::StorageItemTemporaryPageGroupHeader;
use crate::storage_backend::{ClientDatabaseStorageBackend, OwnedPages, SharedPages};
use crate::storage_backend_adapter::storage_item::{
    EncodedStorageItem, StorageItemLink, UniqueStorageItem,
};
use crate::storage_backend_adapter::{
    DATABASE_VERSION, PageGroupKind, StorageItemHandlerArg, check_page_group_size, reclaim_buffer,
};
use std::marker::PhantomData;
use tracing::debug;

/// End of the log of a page group kind, where the next storage item is written
#[derive(Debug, Copy, Clone)]
pub(super) struct LogEnd {
    /// Next sequence number to use
    pub(super) next_sequence_number: u64,
    /// Link to the last storage item, which the next storage item links to
    pub(super) last_link: StorageItemLink,
    /// Index of the page group the next storage item is written to
    pub(super) page_group_index: u32,
    /// Next page offset within the page group, at `0` the page group header is written in front of
    /// the next storage item
    pub(super) inner_next_page_offset: u32,
}

/// Read `num_pages` pages at `offset` into `buffer`, replacing its contents
async fn read_pages<StorageBackend>(
    storage_backend: &StorageBackend,
    buffer: OwnedPages,
    num_pages: u32,
    offset: u32,
) -> Result<OwnedPages, ClientDatabaseError>
where
    StorageBackend: ClientDatabaseStorageBackend,
{
    let (result, buffer) = storage_backend
        .read(buffer, num_pages, offset)
        .await
        .map_err(|_error| ClientDatabaseError::ReadRequestCancelled)?;
    result.map_err(|error| ClientDatabaseError::ReadError {
        error: error.into(),
    })?;

    Ok(buffer)
}

/// Prefix of the header of the first page group in `first_page` with the link to the header and
/// the number of its pages, `None` if the storage backend is not formatted
pub(super) fn first_page_group_header(
    first_page: &SharedPages,
) -> Option<(PageGroupHeaderPrefix, StorageItemLink, u32)> {
    let storage_item = EncodedStorageItem::read_from_pages(first_page).ok()?;
    if !(storage_item.sequence_number == 0 && storage_item.previous_link == StorageItemLink::NONE) {
        return None;
    }

    let prefix = storage_item.decode_page_group_header_prefix().ok()??;

    Some((prefix, storage_item.link, storage_item.num_pages))
}

/// Header of a page group of the database, see [`read_page_group_headers()`]
#[derive(Debug, Copy, Clone)]
pub(super) struct PageGroupHeaderInfo {
    /// Sequence number of the header in the log of its page group kind
    pub(super) sequence_number: u64,
    /// Link to the header
    pub(super) link: StorageItemLink,
    /// The number of pages the header occupies
    pub(super) num_pages: u32,
    /// The header of a temporary page group, `None` for a permanent page group
    pub(super) maybe_temporary_header: Option<StorageItemTemporaryPageGroupHeader>,
}

impl PageGroupHeaderInfo {
    /// Read the header at the start of `page`, `None` if there is no intact header of the database
    /// with `database_parameters`
    fn read(page: &SharedPages, database_parameters: DatabaseParameters) -> Option<Self> {
        let storage_item = EncodedStorageItem::read_from_pages(page).ok()?;
        let prefix = storage_item.decode_page_group_header_prefix().ok()??;
        if prefix.database_parameters() != database_parameters {
            return None;
        }
        let sequence_number = storage_item.sequence_number;
        let link = storage_item.link;
        let num_pages = storage_item.num_pages;

        let maybe_temporary_header = match prefix.page_group_kind {
            PageGroupKind::Permanent => None,
            PageGroupKind::Temporary => {
                let StorageItemTemporary::PageGroupHeader(header) =
                    storage_item.decode().ok()?.storage_item
                else {
                    return None;
                };
                Some(header)
            }
        };

        Some(Self {
            sequence_number,
            link,
            num_pages,
            maybe_temporary_header,
        })
    }
}

/// Read the header in the first page of every page group of the database with
/// `database_parameters`.
///
/// Returns the header of each page group by its index, `None` for a page group that was never used,
/// was used by another database or doesn't start with an intact header. Read errors are returned.
/// Headers are not checked to continue a log.
pub(super) async fn read_page_group_headers<StorageBackend>(
    storage_backend: &StorageBackend,
    database_parameters: DatabaseParameters,
) -> Result<Vec<Option<PageGroupHeaderInfo>>, ClientDatabaseError>
where
    StorageBackend: ClientDatabaseStorageBackend,
{
    let page_group_size = database_parameters.page_group_size;
    let num_page_groups = storage_backend.num_pages() / page_group_size;
    let mut headers = Vec::new();
    let mut buffer = OwnedPages::EMPTY;
    for page_group_index in 0..num_page_groups {
        let page = read_pages(
            storage_backend,
            buffer,
            1,
            page_group_index * page_group_size,
        )
        .await?
        .into_shared();

        headers.push(PageGroupHeaderInfo::read(&page, database_parameters));
        buffer = reclaim_buffer(page);
    }

    Ok(headers)
}

/// Reads the log of a page group kind from where it starts, one page group at a time.
///
/// A storage item is accepted if it is complete, has the next sequence number and links to the
/// last accepted storage item, the log ends at the first one that isn't. Nothing is decoded before
/// it is accepted. Next page group entries are followed to the page group they name, and the log
/// ends there unless its header has the parameters of the database and the page group kind of the
/// log.
#[derive(Debug)]
pub(super) struct LogStream<'a, StorageBackend, SI> {
    storage_backend: &'a StorageBackend,
    database_parameters: DatabaseParameters,
    num_page_groups: u32,
    /// Where the log continues after the last accepted storage item
    log_end: LogEnd,
    /// [`Self::log_end`] before the last call of [`Self::next()`], see
    /// [`Self::end_before_last_entry()`]
    log_end_before_last_entry: LogEnd,
    /// Pages of the page group of [`LogEnd::page_group_index`], `None` once the log ended
    maybe_pages: Option<SharedPages>,
    /// Indices of page groups of the log
    page_group_indices: Vec<u32>,
    storage_item: PhantomData<SI>,
}

impl<'a, StorageBackend> LogStream<'a, StorageBackend, StorageItemPermanent>
where
    StorageBackend: ClientDatabaseStorageBackend,
{
    /// Check the header of the first page, which defines the database, then read the first page
    /// group
    pub(super) async fn new(
        storage_backend: &'a StorageBackend,
    ) -> Result<Self, ClientDatabaseError> {
        let first_page = read_pages(storage_backend, OwnedPages::EMPTY, 1, 0)
            .await?
            .into_shared();
        let (page_group_header, link, num_pages) =
            first_page_group_header(&first_page).ok_or(ClientDatabaseError::Unformatted)?;

        let database_parameters = page_group_header.database_parameters();
        if database_parameters.database_version != DATABASE_VERSION {
            return Err(ClientDatabaseError::UnsupportedDatabaseVersion {
                database_version: database_parameters.database_version,
            });
        }
        check_page_group_size(
            database_parameters.page_group_size,
            storage_backend.num_pages(),
        )
        .map_err(|error| ClientDatabaseError::InvalidPageGroupSize { error })?;
        if page_group_header.page_group_kind != PageGroupKind::Permanent {
            return Err(ClientDatabaseError::NonPermanentFirstPageGroup);
        }

        let mut log_stream = Self::new_unread(
            storage_backend,
            database_parameters,
            LogEnd {
                next_sequence_number: 1,
                last_link: link,
                page_group_index: PageGroupKind::Permanent.first_page_group_index(),
                inner_next_page_offset: num_pages,
            },
        );
        log_stream.maybe_pages = Some(
            read_pages(
                storage_backend,
                reclaim_buffer(first_page),
                database_parameters.page_group_size,
                0,
            )
            .await?
            .into_shared(),
        );

        Ok(log_stream)
    }
}

impl<'a, StorageBackend> LogStream<'a, StorageBackend, StorageItemTemporary>
where
    StorageBackend: ClientDatabaseStorageBackend,
{
    /// Read the first temporary page group of the database of `permanent_log_stream`, the log
    /// starts with its header
    pub(super) async fn new(
        permanent_log_stream: &LogStream<'a, StorageBackend, StorageItemPermanent>,
    ) -> Result<Self, ClientDatabaseError> {
        let mut log_stream = Self::new_unread(
            permanent_log_stream.storage_backend,
            permanent_log_stream.database_parameters,
            LogEnd {
                next_sequence_number: 0,
                last_link: StorageItemLink::NONE,
                page_group_index: PageGroupKind::Temporary.first_page_group_index(),
                inner_next_page_offset: 0,
            },
        );
        // A storage backend with a single page group doesn't have the first temporary page group
        if log_stream.log_end.page_group_index < log_stream.num_page_groups {
            log_stream.maybe_pages = log_stream.read_page_group(OwnedPages::EMPTY).await?;
        }

        Ok(log_stream)
    }

    /// Read temporary page group `page_group_index` of the database of `permanent_log_stream`, the
    /// log starts after its `header`, which is accepted as it is
    pub(super) async fn new_after_header(
        permanent_log_stream: &LogStream<'a, StorageBackend, StorageItemPermanent>,
        page_group_index: u32,
        header: &PageGroupHeaderInfo,
    ) -> Result<Self, ClientDatabaseError> {
        let database_parameters = permanent_log_stream.database_parameters;
        let page_group_size = database_parameters.page_group_size;
        let mut log_stream = Self::new_unread(
            permanent_log_stream.storage_backend,
            database_parameters,
            LogEnd {
                next_sequence_number: header.sequence_number + 1,
                last_link: header.link,
                page_group_index,
                inner_next_page_offset: header.num_pages,
            },
        );
        log_stream.maybe_pages = Some(
            read_pages(
                log_stream.storage_backend,
                OwnedPages::EMPTY,
                page_group_size,
                page_group_index * page_group_size,
            )
            .await?
            .into_shared(),
        );

        Ok(log_stream)
    }
}

impl<'a, StorageBackend, SI> LogStream<'a, StorageBackend, SI>
where
    StorageBackend: ClientDatabaseStorageBackend,
    SI: UniqueStorageItem,
{
    /// Create a stream of the log that continues at `log_end`, without reading anything yet
    fn new_unread(
        storage_backend: &'a StorageBackend,
        database_parameters: DatabaseParameters,
        log_end: LogEnd,
    ) -> Self {
        Self {
            storage_backend,
            database_parameters,
            num_page_groups: storage_backend.num_pages() / database_parameters.page_group_size,
            log_end,
            log_end_before_last_entry: log_end,
            maybe_pages: None,
            page_group_indices: vec![log_end.page_group_index],
            storage_item: PhantomData,
        }
    }

    /// Parameters of the database the log belongs to
    pub(super) fn database_parameters(&self) -> DatabaseParameters {
        self.database_parameters
    }

    /// Page offset of the first page of the page group the log starts in
    pub(super) fn first_page_offset(&self) -> u32 {
        let first_page_group_index = self
            .page_group_indices
            .first()
            .copied()
            .expect("The log always starts in a page group; qed");

        first_page_group_index * self.database_parameters.page_group_size
    }

    /// Indices of page groups of the log whose headers were accepted, which excludes the page group
    /// the end is in when its header wasn't accepted
    pub(super) fn reached_page_group_indices(&self) -> &[u32] {
        let num_reached_page_groups = if self.log_end.inner_next_page_offset == 0 {
            self.page_group_indices.len().saturating_sub(1)
        } else {
            self.page_group_indices.len()
        };

        self.page_group_indices
            .get(..num_reached_page_groups)
            .unwrap_or_default()
    }

    /// End of the log and indices of its page groups, including the one the end is in
    pub(super) fn finish(self) -> (LogEnd, Vec<u32>) {
        (self.log_end, self.page_group_indices)
    }

    /// End the log where it ended before the last call of [`Self::next()`]
    pub(super) fn end_before_last_entry(&mut self) {
        self.log_end = self.log_end_before_last_entry;
        let num_log_page_groups = self
            .page_group_indices
            .iter()
            .rposition(|&page_group_index| page_group_index == self.log_end.page_group_index)
            .expect("Page group of the log end is one of the page groups of the log; qed")
            + 1;
        self.page_group_indices.truncate(num_log_page_groups);
        self.maybe_pages = None;
    }

    /// Read the next storage item and return it with the link to it, `None` once the log ends
    pub(super) async fn next(
        &mut self,
    ) -> Result<Option<(StorageItemHandlerArg<SI>, StorageItemLink)>, ClientDatabaseError> {
        let page_group_size = self.database_parameters.page_group_size;
        self.log_end_before_last_entry = self.log_end;

        loop {
            let Some(pages) = self.maybe_pages.take() else {
                return Ok(None);
            };

            let sequence_number = self.log_end.next_sequence_number;
            let inner_page_offset = self.log_end.inner_next_page_offset;
            let page_offset = self.log_end.page_group_index * page_group_size + inner_page_offset;
            let Some((storage_item, link, num_pages)) =
                self.read_storage_item(&pages, inner_page_offset)?
            else {
                return Ok(None);
            };

            self.log_end.next_sequence_number += 1;
            self.log_end.last_link = link;

            if let Some(&StorageItemNextPageGroup { page_group_index }) =
                storage_item.as_next_page_group()
            {
                if page_group_index >= self.num_page_groups {
                    return Err(ClientDatabaseError::InvalidLogEntry {
                        sequence_number,
                        page_offset,
                    });
                }
                self.log_end.page_group_index = page_group_index;
                self.log_end.inner_next_page_offset = 0;
                self.page_group_indices.push(page_group_index);
                self.maybe_pages = self.read_page_group(reclaim_buffer(pages)).await?;
                continue;
            }

            // A header only starts a page group, and the last page of a page group is left for a
            // next page group entry
            if storage_item.is_page_group_header()
                || inner_page_offset + num_pages >= page_group_size
            {
                return Err(ClientDatabaseError::InvalidLogEntry {
                    sequence_number,
                    page_offset,
                });
            }
            self.log_end.inner_next_page_offset += num_pages;
            self.maybe_pages = Some(pages);

            return Ok(Some((
                StorageItemHandlerArg {
                    storage_item,
                    page_offset,
                    num_pages,
                },
                link,
            )));
        }
    }

    /// Read the page group of [`LogEnd::page_group_index`] into `buffer` and accept its header.
    ///
    /// Returns `None` if the header is not accepted, which ends the log.
    async fn read_page_group(
        &mut self,
        buffer: OwnedPages,
    ) -> Result<Option<SharedPages>, ClientDatabaseError> {
        let page_group_size = self.database_parameters.page_group_size;
        let page_offset = self.log_end.page_group_index * page_group_size;
        let pages = read_pages(self.storage_backend, buffer, page_group_size, page_offset)
            .await?
            .into_shared();

        let sequence_number = self.log_end.next_sequence_number;
        let Some(storage_item) = self.read_encoded_storage_item(&pages, 0) else {
            return Ok(None);
        };
        // The kind of the page group is only known from the prefix of its header
        let Some(prefix) = storage_item
            .decode_page_group_header_prefix()
            .ok()
            .flatten()
        else {
            return Err(ClientDatabaseError::InvalidLogEntry {
                sequence_number,
                page_offset,
            });
        };
        if !(prefix.database_parameters() == self.database_parameters
            && prefix.page_group_kind == SI::PAGE_GROUP_KIND)
        {
            debug!(
                page_group_kind = ?SI::PAGE_GROUP_KIND,
                page_group_index = self.log_end.page_group_index,
                "Page group header belongs to another database or page group kind, the log ends \
                here"
            );
            return Ok(None);
        }
        let link = storage_item.link;
        let num_pages = storage_item.num_pages;
        Self::decode_storage_item(storage_item, page_offset)?;

        self.log_end.next_sequence_number += 1;
        self.log_end.last_link = link;
        self.log_end.inner_next_page_offset = num_pages;

        Ok(Some(pages))
    }

    /// Read the storage item at `inner_page_offset` of `pages` of the page group of
    /// [`LogEnd::page_group_index`] and decode it if it continues the log.
    ///
    /// Returns the storage item, the link to it and the number of its pages, or `None` if it
    /// doesn't continue the log.
    fn read_storage_item(
        &self,
        pages: &SharedPages,
        inner_page_offset: u32,
    ) -> Result<Option<(SI, StorageItemLink, u32)>, ClientDatabaseError> {
        let Some(storage_item) = self.read_encoded_storage_item(pages, inner_page_offset) else {
            return Ok(None);
        };
        let page_offset = self.log_end.page_group_index * self.database_parameters.page_group_size
            + inner_page_offset;
        let link = storage_item.link;
        let num_pages = storage_item.num_pages;

        Ok(Some((
            Self::decode_storage_item(storage_item, page_offset)?,
            link,
            num_pages,
        )))
    }

    /// Read the storage item at `inner_page_offset` of `pages` of the page group of
    /// [`LogEnd::page_group_index`] without decoding it, `None` if it doesn't continue the log
    fn read_encoded_storage_item(
        &self,
        pages: &SharedPages,
        inner_page_offset: u32,
    ) -> Option<EncodedStorageItem> {
        let page_offset = self.log_end.page_group_index * self.database_parameters.page_group_size
            + inner_page_offset;
        let remaining_pages = pages
            .get_slice(inner_page_offset * SharedPages::ALIGN..)
            .and_then(|rest| rest.try_into_start_align().ok())
            .expect("Accepted storage items end at a page boundary within the page group; qed");
        let storage_item = match EncodedStorageItem::read_from_pages(&remaining_pages) {
            Ok(storage_item) => storage_item,
            Err(error) => {
                debug!(
                    page_group_kind = ?SI::PAGE_GROUP_KIND,
                    page_offset,
                    %error,
                    "Failed to read storage item, the log ends here"
                );
                return None;
            }
        };

        if !(storage_item.sequence_number == self.log_end.next_sequence_number
            && storage_item.previous_link == self.log_end.last_link)
        {
            debug!(
                page_group_kind = ?SI::PAGE_GROUP_KIND,
                page_offset,
                sequence_number = storage_item.sequence_number,
                "Storage item doesn't continue the log, the log ends here"
            );
            return None;
        }

        Some(storage_item)
    }

    /// Decode `storage_item` at `page_offset`, which continues the log, so failing to decode it is
    /// an error
    fn decode_storage_item(
        storage_item: EncodedStorageItem,
        page_offset: u32,
    ) -> Result<SI, ClientDatabaseError> {
        let sequence_number = storage_item.sequence_number;

        storage_item
            .decode::<SI>()
            .map(|container| container.storage_item)
            .map_err(|error| {
                debug!(
                    page_group_kind = ?SI::PAGE_GROUP_KIND,
                    page_offset,
                    sequence_number,
                    %error,
                    "Failed to decode storage item"
                );

                ClientDatabaseError::InvalidLogEntry {
                    sequence_number,
                    page_offset,
                }
            })
    }
}
