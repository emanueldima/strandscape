import init, { TileWorker } from './pkg/strandscape.js';

// Fetch, decode, and mesh tiles off the main thread.
// Request: [zoom, x, y]. Reply: transferred tile bytes, or an error string.
const ready = init().then(() => new TileWorker());

self.onmessage = async ({ data: [zoom, x, y] }) => {
  try {
    const bytes = await (await ready).load(zoom, x, y);
    self.postMessage(bytes, [bytes.buffer]);
  } catch (error) {
    self.postMessage(String(error?.message ?? error));
  }
};
