use crate::page_group::page_group_header::PageGroupHeaderPrefix;
use crate::storage_backend_adapter::storage_item::fields::{
    FieldsReader, FieldsWriter, StorageItemFields,
};
use crate::storage_backend_adapter::storage_item::{StorageItemError, StorageItemLink};
use ab_io_type::trivial_type::TrivialType;

/// Page offset of the base block, the oldest block kept in memory, or [`Self::NONE`]
#[derive(Debug, Copy, Clone, Eq, PartialEq, TrivialType)]
#[repr(C)]
pub(crate) struct BaseBlockPageOffset(u32);

impl BaseBlockPageOffset {
    /// There is no base block yet, the temporary log starts at the beginning of the first temporary
    /// page group.
    ///
    /// No storage item starts at this page offset, since a storage backend has at most `u32::MAX`
    /// pages.
    pub(crate) const NONE: Self = Self(u32::MAX);

    /// Base block that starts at `page_offset`
    #[inline(always)]
    pub(crate) const fn new(page_offset: u32) -> Self {
        Self(page_offset)
    }

    /// Page offset of the base block, `None` for [`Self::NONE`]
    #[inline(always)]
    pub(crate) fn page_offset(self) -> Option<u32> {
        (self != Self::NONE).then_some(self.0)
    }
}

/// Header of a temporary page group: the prefix and where replay of the temporary log can start
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(crate) struct StorageItemTemporaryPageGroupHeader {
    pub(crate) prefix: PageGroupHeaderPrefix,
    /// Link to the permanent storage item whose commit is the last commit in front of this header
    /// in the temporary log, [`StorageItemLink::NONE`] if there is none
    pub(crate) committed_link: StorageItemLink,
    /// Base block when this header was written
    pub(crate) base_block_page_offset: BaseBlockPageOffset,
}

impl StorageItemFields for StorageItemTemporaryPageGroupHeader {
    #[inline(always)]
    fn write_fields<Writer>(&self, writer: &mut Writer) -> Result<(), Writer::Error>
    where
        Writer: FieldsWriter,
    {
        self.prefix.write_fields(writer)?;
        writer.write_trivial(&self.committed_link)?;
        writer.write_trivial(&self.base_block_page_offset)
    }

    #[inline(always)]
    fn read_fields(reader: &mut FieldsReader<'_>) -> Result<Self, StorageItemError> {
        Ok(Self {
            prefix: PageGroupHeaderPrefix::read_fields(reader)?,
            committed_link: *reader.read_trivial()?,
            base_block_page_offset: *reader.read_trivial()?,
        })
    }
}
