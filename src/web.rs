use {
    crate::{
        app::{App, Debug, Target, Viewport},
        geography,
        tiles::TileInfo,
    },
    std::{cell::RefCell, rc::Rc},
    wasm_bindgen::{JsError, JsValue, prelude::wasm_bindgen},
    web_sys::{HtmlCanvasElement, Worker},
};

#[wasm_bindgen]
pub struct WebApp(App);

#[wasm_bindgen]
impl WebApp {
    // JavaScript passes plain values, not structs.
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        canvas: HtmlCanvasElement,
        workers: Vec<Worker>,
        font_bytes: Vec<u8>,
        config_json: String,
        width: u32,
        height: u32,
        scale_factor: f64,
        preference: &str,
    ) -> Result<WebApp, JsError> {
        let (app, css) = App::create(
            Target::from(canvas),
            workers,
            font_bytes,
            config_json,
            Viewport {
                width,
                height,
                scale_factor,
            },
            preference,
        )
        .await?;
        apply_style(&css)?;
        Ok(Self(app))
    }

    pub fn set_theme(&mut self, preference: &str) -> Result<(), JsError> {
        apply_style(&self.0.set_theme(preference)?)
    }

    pub fn set_debug(&mut self, shown: bool) -> Result<(), JsError> {
        let debug = if shown { Debug::Shown } else { Debug::Hidden };
        Ok(self.0.set_debug(debug)?)
    }

    pub fn triangles(&self) -> usize {
        self.0.triangles()
    }

    pub fn draw(&mut self) -> Result<bool, JsError> {
        Ok(self.0.draw()?)
    }

    pub fn fetch_next_tile(&mut self) -> Option<js_sys::Promise> {
        let fetch = self.0.fetch_next()?;
        Some(wasm_bindgen_futures::future_to_promise(async move {
            fetch.await.map_err(JsError::from)?;
            Ok(wasm_bindgen::JsValue::UNDEFINED)
        }))
    }

    pub fn retry_tiles(&mut self) {
        self.0.retry_tiles();
    }

    pub fn active_tiles(&self) -> Vec<String> {
        self.0.active_tiles()
    }

    pub fn resize(&mut self, width: u32, height: u32, scale_factor: f64) -> Result<(), JsError> {
        Ok(self.0.resize(Viewport {
            width,
            height,
            scale_factor,
        })?)
    }

    pub fn orbit(&mut self, x: f32, y: f32) {
        self.0.orbit(x, y);
    }

    pub fn pan(&mut self, x: f32, y: f32) {
        self.0.pan(x, y);
    }

    pub fn focus(&mut self, x: f32, y: f32) -> Result<Option<String>, JsError> {
        Ok(self.0.focus(x, y)?)
    }

    pub fn zoom(&mut self, scroll: f32, x: f32, y: f32) {
        self.0.zoom(scroll, x, y);
    }

    pub fn scroll_timeline(&mut self, x: f32, y: f32, delta: f32) -> Result<bool, JsError> {
        Ok(self.0.scroll_timeline(x, y, delta)?)
    }
}

// Worker-side tile loader; web/tile-worker.js forwards one request at a time.
#[wasm_bindgen]
pub struct TileWorker(Rc<RefCell<Option<geography::TileSource>>>);

#[wasm_bindgen]
impl TileWorker {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Result<TileWorker, JsError> {
        let source = geography::tile_source()?;
        Ok(Self(Rc::new(RefCell::new(Some(source)))))
    }

    // Resolve to `geography::encode` bytes for the main thread's TileLoader.
    pub fn load(&self, zoom: u8, x: u32, y: u32) -> js_sys::Promise {
        let slot = Rc::clone(&self.0);
        wasm_bindgen_futures::future_to_promise(async move {
            let mut source = slot
                .borrow_mut()
                .take()
                .ok_or_else(|| JsError::new("Tile request already pending"))?;
            let result = geography::fetch_tile(&mut source, TileInfo { zoom, x, y }).await;
            *slot.borrow_mut() = Some(source);
            let bytes = geography::encode(&result.map_err(JsError::from)?);
            Ok(JsValue::from(js_sys::Uint8Array::from(bytes.as_slice())))
        })
    }
}

fn apply_style(css: &str) -> Result<(), JsError> {
    let root = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.document_element())
        .ok_or_else(|| JsError::new("Missing page document"))?;
    root.set_attribute("style", css)
        .map_err(|_| JsError::new("Could not apply page theme"))
}
