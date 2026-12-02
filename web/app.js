import init, { WebApp } from './pkg/strandscape.js';

async function run() {
  const canvas = document.getElementById('scene');
  const status = document.getElementById('status');
  const fps = document.getElementById('fps');
  const defaultFont = 'https://raw.githubusercontent.com/google/fonts/main/ofl/abeezee/ABeeZee-Regular.ttf';
  const query = new URLSearchParams(location.search);
  const fontUrl = query.get('font') ?? defaultFont;

  function report(error) {
    status.textContent = `Strandscape: ${error.message ?? error}`;
    status.hidden = false;
    console.error(error);
  }

  try {
    const [response] = await Promise.all([fetch(fontUrl), init()]);
    if (!response.ok) throw new Error(`Font download returned HTTP ${response.status}`);
    const bytes = new Uint8Array(await response.arrayBuffer());
    let viewport = measure(canvas);
    canvas.width = viewport[0];
    canvas.height = viewport[1];
    const themeQuery = matchMedia('(prefers-color-scheme: dark)');
    // Tiles load in a worker so decoding and meshing never block drawing.
    const worker = new Worker(new URL('./tile-worker.js', import.meta.url), { type: 'module' });
    const app = await WebApp.create(canvas, worker, bytes, ...viewport,
      themeQuery.matches ? 'dark' : 'light');
    let previousTileIds;
    app.draw();
    logVisibleTiles();
    status.hidden = true;

    const sampleMs = 500;
    const idleMs = 250;
    let sampleStart = null;
    let lastDrawEnd = null;
    let intervals = 0;
    let drawMs = 0;
    let frame = null;
    let retryTimer = null;

    function logVisibleTiles() {
      const ids = app.visible_tiles();
      const list = ids.join(' · ');
      if (list === previousTileIds) return;

      previousTileIds = list;
      console.debug(`Visible tiles (${ids.length})`, list);
    }

    function draw(timestamp) {
      frame = null;
      try {
        const next = measure(canvas);
        if (next.some((value, index) => value !== viewport[index])) {
          canvas.width = next[0];
          canvas.height = next[1];
          app.resize(...next);
          viewport = next;
        }
        const start = performance.now();
        if (app.draw()) requestDraw();
        lastDrawEnd = performance.now();
        logVisibleTiles();
        app.fetch_next_tile()?.then(requestDraw, error => {
          console.warn('Tile detail unavailable', error);
          requestDraw();
          if (retryTimer !== null) return;
          retryTimer = setTimeout(() => {
            retryTimer = null;
            app.retry_tiles();
            requestDraw();
          }, 30000);
        });

        // The first redraw after idle starts the clock for the next frame interval.
        if (sampleStart === null) {
          sampleStart = timestamp;
          return;
        }
        intervals += 1;
        drawMs += lastDrawEnd - start;
        const elapsed = timestamp - sampleStart;
        if (elapsed >= sampleMs) {
          fps.textContent = `${Math.round(intervals * 1000 / elapsed)} FPS · ${(drawMs / intervals).toFixed(1)} ms draw`;
          fps.hidden = false;
          sampleStart = timestamp;
          intervals = 0;
          drawMs = 0;
        }
      } catch (error) {
        report(error);
      }
    }

    function requestDraw() {
      if (frame !== null) return;
      if (lastDrawEnd !== null && performance.now() - lastDrawEnd >= idleMs) {
        sampleStart = null;
        intervals = 0;
        drawMs = 0;
      }
      frame = requestAnimationFrame(draw);
    }

    themeQuery.addEventListener('change', (event) => {
      try {
        app.set_theme(event.matches ? 'dark' : 'light');
        requestDraw();
      } catch (error) {
        report(error);
      }
    });

    const dragThreshold = 3;
    let pointer = null;
    let dragged = false;
    canvas.addEventListener('pointerdown', (event) => {
      if (event.button !== 0 || pointer) return;
      pointer = { id: event.pointerId, x: event.clientX, y: event.clientY };
      dragged = false;
      canvas.setPointerCapture(event.pointerId);
    });
    canvas.addEventListener('pointermove', (event) => {
      if (!pointer || event.pointerId !== pointer.id) return;
      if (!(event.buttons & 1)) {
        pointer = null;
        return;
      }
      const x = event.clientX - pointer.x;
      const y = event.clientY - pointer.y;
      // Keep small click movements from becoming drags.
      if (!dragged && Math.hypot(x, y) < dragThreshold) return;
      dragged = true;
      const rect = canvas.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0) {
        if (event.ctrlKey || event.metaKey) {
          app.orbit(-x / rect.width, -y / rect.height);
        } else {
          // Move the map with the pointer by translating the camera oppositely.
          app.pan(-x / rect.height, -y / rect.height);
        }
        requestDraw();
      }
      pointer.x = event.clientX;
      pointer.y = event.clientY;
    });
    for (const type of ['pointerup', 'pointercancel', 'lostpointercapture']) {
      canvas.addEventListener(type, (event) => {
        if (event.pointerId === pointer?.id) pointer = null;
      });
    }
    canvas.addEventListener('click', (event) => {
      if (dragged) return;
      const rect = canvas.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      try {
        app.focus((event.clientX - rect.left) / rect.width * 2 - 1,
          1 - (event.clientY - rect.top) / rect.height * 2);
        status.hidden = true;
        requestDraw();
      } catch (error) {
        report(error);
      }
    });
    canvas.addEventListener('wheel', (event) => {
      event.preventDefault();
      // Normalize scrolling to CSS pixels, including trackpad pinch zoom.
      const lineHeight = 16;
      const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? lineHeight
        : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? canvas.clientHeight : 1;
      const rect = canvas.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      try {
        if (event.ctrlKey || event.metaKey || !app.scroll_timeline(
          (event.clientX - rect.left) / rect.width * 2 - 1,
          1 - (event.clientY - rect.top) / rect.height * 2,
          (Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.deltaY) * unit,
        )) {
          app.zoom(event.deltaY * unit,
            (event.clientX - rect.left) / rect.width * 2 - 1,
            1 - (event.clientY - rect.top) / rect.height * 2);
        }
        requestDraw();
      } catch (error) {
        report(error);
      }
    }, { passive: false });

    // Rearm the query after each display-scale change.
    let scaleQuery;
    function watchScale() {
      scaleQuery = matchMedia(`(resolution: ${devicePixelRatio}dppx)`);
      scaleQuery.addEventListener('change', () => {
        requestDraw();
        watchScale();
      }, { once: true });
    }

    const observer = new ResizeObserver(requestDraw);
    observer.observe(canvas);
    window.addEventListener('resize', requestDraw);
    watchScale();
  } catch (error) {
    report(error);
  }
}

function measure(canvas) {
  const rect = canvas.getBoundingClientRect();
  const scale = devicePixelRatio;
  return [Math.round(rect.width * scale), Math.round(rect.height * scale), scale];
}

run();
