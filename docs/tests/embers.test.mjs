import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

test('the homepage embers load without imports and draw light', async () => {
  const module = await WebAssembly.compile(await readFile(new URL('../src/assets/embers.wasm', import.meta.url)));
  assert.deepEqual(WebAssembly.Module.imports(module), []);
  const { exports: lib } = await WebAssembly.instantiate(module, {});
  lib.__wasm_call_ctors?.();
  const [w, h] = [155, 140];
  const length = lib.embers_state_len(0);
  const state = lib.blood_alloc(length * 4, 16) >>> 0;
  const pixels = lib.blood_alloc(w * h * 4, 16) >>> 0;
  lib.embers_init(state, length, 7);
  for (let i = 0; i < 30; i++) {
    lib.embers_frame(state, length, pixels, w * h * 4, w, h, i / 60, 1 / 60, 300, 280, 400, 0, i === 9 ? 1 : 0);
  }
  const picture = new Uint8Array(lib.memory.buffer, pixels, w * h * 4);
  assert.ok(picture.every((value, i) => i % 4 !== 3 || value === 255));
  assert.ok(picture.some((value, i) => i % 4 !== 3 && value > 100));
});
