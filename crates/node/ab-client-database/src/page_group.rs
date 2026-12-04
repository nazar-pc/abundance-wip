pub(crate) mod next_page_group;
pub(crate) mod page_group_header;
pub(crate) mod permanent;
pub(crate) mod slice;
pub(crate) mod temporary;

use crate::page_group::permanent::StorageItemPermanentVariant;
use crate::page_group::temporary::StorageItemTemporaryVariant;

/// Variant of page group headers in page groups of both kinds
pub(crate) const PAGE_GROUP_HEADER_VARIANT: u8 = StorageItemPermanentVariant::PageGroupHeader as u8;

// Page group headers and next page group entries have the same variants in page groups of both
// kinds, a header is read before its page group kind is known
const {
    assert!(
        StorageItemPermanentVariant::PageGroupHeader as u8
            == StorageItemTemporaryVariant::PageGroupHeader as u8,
        "Page group headers have the same variant in page groups of both kinds"
    );
    assert!(
        StorageItemPermanentVariant::NextPageGroup as u8
            == StorageItemTemporaryVariant::NextPageGroup as u8,
        "Next page group entries have the same variant in page groups of both kinds"
    );
}
