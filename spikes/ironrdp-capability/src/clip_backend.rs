//! Minimal text-only CLIPRDR backend for row 6. State is shared so the harness can observe it.
//! (Windows backends live in `ironrdp-cliprdr-native`; this spike only needs protocol-level text.)

use std::sync::{Arc, Mutex};

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
};

#[derive(Debug, Default)]
pub struct ClipState {
    pub ready: bool,
    /// Server sent Monitor Ready: the app must now call `initiate_copy` (caps + format list).
    pub initial_format_list_requested: bool,
    pub negotiated: Option<ClipboardGeneralCapabilityFlags>,
    pub remote_formats: Vec<u32>,
    pub format_list_ok: Option<bool>,
    /// Server asked for our data (we are the copy source).
    pub pending_request: Option<ClipboardFormatId>,
    pub requests_seen: u32,
    /// Text received from the server after our paste request.
    pub received_text: Option<String>,
    pub received_error: bool,
    /// Thread that ran the last backend callback (Windows backend threading note).
    pub callback_thread: Option<String>,
}

pub type SharedClip = Arc<Mutex<ClipState>>;

#[derive(Debug)]
pub struct TextBackend {
    state: SharedClip,
}

impl TextBackend {
    pub fn new(state: SharedClip) -> Self {
        Self { state }
    }

    fn with(&self, f: impl FnOnce(&mut ClipState)) {
        if let Ok(mut s) = self.state.lock() {
            s.callback_thread = Some(format!("{:?}", std::thread::current().id()));
            f(&mut s);
        }
    }
}

ironrdp_core::impl_as_any!(TextBackend);

impl CliprdrBackend for TextBackend {
    fn temporary_directory(&self) -> &str {
        ".cliprdr"
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
    }

    fn on_ready(&mut self) {
        self.with(|s| s.ready = true);
    }

    fn on_request_format_list(&mut self) {
        self.with(|s| s.initial_format_list_requested = true);
    }

    fn on_format_list_response(&mut self, ok: bool) {
        self.with(|s| s.format_list_ok = Some(ok));
    }

    fn on_process_negotiated_capabilities(
        &mut self,
        capabilities: ClipboardGeneralCapabilityFlags,
    ) {
        self.with(|s| s.negotiated = Some(capabilities));
    }

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        let ids: Vec<u32> = available_formats.iter().map(|f| f.id().value()).collect();
        self.with(|s| s.remote_formats = ids);
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        self.with(|s| {
            s.requests_seen += 1;
            s.pending_request = Some(request.format);
        });
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let text = if response.is_error() {
            None
        } else {
            response.to_unicode_string().ok()
        };
        self.with(|s| {
            s.received_error = response.is_error();
            s.received_text = text.map(|t| t.trim_end_matches('\0').to_owned());
        });
    }

    fn on_file_contents_request(&mut self, _request: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _response: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _data_id: LockDataId) {}

    fn on_unlock(&mut self, _data_id: LockDataId) {}
}
