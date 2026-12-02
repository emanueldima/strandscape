use {
    super::TileError,
    js_sys::{Promise, Uint8Array},
    wasm_bindgen::{JsCast, prelude::wasm_bindgen},
    wasm_bindgen_futures::JsFuture,
};

pub(super) async fn fetch_bytes(url: &str) -> Result<Vec<u8>, TileError> {
    let response = JsFuture::from(global_fetch(url))
        .await
        .map_err(|error| TileError::Fetch(format!("{url}: {error:?}")))?
        .dyn_into::<web_sys::Response>()
        .map_err(|error| TileError::Fetch(format!("{url}: {error:?}")))?;
    if !response.ok() {
        return Err(TileError::Fetch(format!(
            "{url}: HTTP {}",
            response.status()
        )));
    }

    // Read response bytes without image decoding or color conversion in the browser.
    let buffer = response
        .array_buffer()
        .map_err(|error| TileError::Fetch(format!("{url}: {error:?}")))?;
    let buffer = JsFuture::from(buffer)
        .await
        .map_err(|error| TileError::Fetch(format!("{url}: {error:?}")))?;
    Ok(Uint8Array::new(&buffer).to_vec())
}

#[wasm_bindgen]
extern "C" {
    // Windows and workers both expose `fetch` globally; workers have no `window`.
    #[wasm_bindgen(js_name = fetch)]
    fn global_fetch(url: &str) -> Promise;
}
