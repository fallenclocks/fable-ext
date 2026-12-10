//! Re-export of the shared `.bxml` ↔ `DataDocument` adapter (see the `fablex-bxml` crate).

pub use fablex_bxml::{
    bxml_to_data_document, data_to_bxml_document, data_to_bxml_document_with_base,
};
