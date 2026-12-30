// The page's side of the arch. Blood (docs/arch3d) works out every shape, texture and movement;
// this file hands its numbers to the graphics card, and scrolling and taps to Blood.
import { shaders } from './shaders.js';

// Places in Blood's list: see src/scene.blood.
const SCENE = 2048, WORDS = 120, DOT = 140, BUTTON = 141, MATRICES = 160, STONE = 480, WAITING = 560, INPUT = 620;
const CORNER = 48, CONTROL = 160;
const LABELS = ['Update the game', 'Updating…', 'FableExt is finding the parts…', 'Update the game again'];

/** Draws the story in `root` with the compiled Blood in `wasm`. Resolves once the first picture is
    on screen; rejects if this browser can't draw it, and the caller then keeps the still version. */
export async function run(root, wasm) {
  const $ = (q) => root.querySelector(q);
  const stage = $('[data-stage]'), canvas = $('canvas'), boom = $('[data-boom]'), caps = [...root.querySelectorAll('[data-cap]')];
  const small = Math.min(innerWidth, innerHeight) < 600;
  // Gives the page a moment to answer taps and scrolling between two heavy steps.
  const breathe = () => new Promise((ok) => setTimeout(ok));

  // Without a graphics card every frame would be drawn by the processor, so refuse that (`archTest` allows it, for tests).
  const gl = canvas.getContext('webgl2', { antialias: false, alpha: false, depth: false, powerPreference: 'high-performance', failIfMajorPerformanceCaveat: !window.archTest });
  if (!gl) throw new Error('no WebGL 2');
  if (!gl.getExtension('EXT_color_buffer_float') && !gl.getExtension('EXT_color_buffer_half_float')) throw new Error('no HDR drawing');
  const wide = gl.getExtension('EXT_texture_filter_anisotropic'), side = gl.getExtension('KHR_parallel_shader_compile');

  // Compile everything at once and let the card work on it while Blood does its part.
  const programs = {};
  for (const [name, code] of Object.entries(shaders)) {
    const p = gl.createProgram();
    code.forEach((text, i) => {
      const s = gl.createShader(i ? gl.FRAGMENT_SHADER : gl.VERTEX_SHADER);
      gl.shaderSource(s, text); gl.compileShader(s); gl.attachShader(p, s);
    });
    gl.linkProgram(p);
    programs[name] = { p, at: {} };
  }

  const { instance: { exports: blood } } = await WebAssembly.instantiate(await (await fetch(wasm)).arrayBuffer());
  blood.__wasm_call_ctors?.();
  const list = (n, bytes = 4) => {
    const at = blood.blood_alloc(n * bytes, 16) >>> 0;
    if (!at) throw new Error('no memory');
    return { at, n, bytes, args: [at, n] };
  };
  const see = (l, Type) => new Type(blood.memory.buffer, l.at, l.n);
  const drop = (l) => blood.blood_free(l.at, l.n * l.bytes);

  // ---------- shapes
  const buffer = (target, data, use = gl.STATIC_DRAW) => { const b = gl.createBuffer(); gl.bindBuffer(target, b); gl.bufferData(target, data, use); return b; };
  const attributes = (stride, each, first, spin = 0) => {
    let o = 0;
    for (const n of each) { gl.enableVertexAttribArray(first); gl.vertexAttribPointer(first, n, gl.FLOAT, false, stride, o); gl.vertexAttribDivisor(first, spin); first++; o += n * 4; }
  };
  const corners = list(small ? 700000 : 1500000), ends = list(small ? 300000 : 700000), partList = list(16);
  await breathe();
  const used = blood.arch_shapes(...corners.args, ...ends.args, ...partList.args, small ? 1 : 0);
  const parts = [...see(partList, Uint32Array)];
  const shapes = gl.createVertexArray();
  gl.bindVertexArray(shapes);
  const shapeData = buffer(gl.ARRAY_BUFFER, see(corners, Float32Array).subarray(0, used * 12));
  attributes(CORNER, [3, 3, 3, 3], 0);
  const linkData = buffer(gl.ELEMENT_ARRAY_BUFFER, see(ends, Uint32Array).subarray(0, parts[14] + parts[15]));
  [corners, ends, partList].forEach(drop);
  await breathe();

  const many = [small ? 60 : 120, small ? 14000 : 52000, small ? 260 : 800];
  const lists = [list(many[0] * 9), list(many[1] * 8), list(many[2] * 6)];
  blood.arch_things(...lists.flatMap((l) => l.args));
  const instanced = (data, stride, each) => {
    const v = gl.createVertexArray();
    gl.bindVertexArray(v); gl.bindBuffer(gl.ARRAY_BUFFER, shapeData); attributes(CORNER, [3, 3, 3, 3], 0);
    buffer(gl.ARRAY_BUFFER, data); attributes(stride, each, 4, 1); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, linkData);
    return v;
  };
  const trees = instanced(see(lists[0], Float32Array), 36, [4, 2, 3]), grass = instanced(see(lists[1], Float32Array), 32, [4, 4]);
  const flowers = gl.createVertexArray();
  gl.bindVertexArray(flowers); buffer(gl.ARRAY_BUFFER, see(lists[2], Float32Array)); attributes(24, [3, 3], 0);
  lists.forEach(drop);

  // ---------- textures
  const size = small ? 256 : 512;
  const picture = list(size * size * 4, 1), heights = list(size * size), signs = list(128 * 128 * 4, 1);
  for (let i = 0; blood.arch_stone(...picture.args, ...heights.args, size, i); i++) await breathe();
  blood.arch_signs(...signs.args, 128);
  const texture = (w, h, inside, outside, data, wrap, soft) => {
    const t = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, t);
    gl.texImage2D(gl.TEXTURE_2D, 0, inside, w, h, 0, outside, data ? gl.UNSIGNED_BYTE : inside === gl.RGBA16F ? gl.HALF_FLOAT : gl.UNSIGNED_INT, data);
    if (soft) gl.generateMipmap(gl.TEXTURE_2D);
    for (const [k, v] of [[gl.TEXTURE_WRAP_S, wrap], [gl.TEXTURE_WRAP_T, wrap], [gl.TEXTURE_MAG_FILTER, gl.LINEAR], [gl.TEXTURE_MIN_FILTER, soft ? gl.LINEAR_MIPMAP_LINEAR : gl.LINEAR]]) gl.texParameteri(gl.TEXTURE_2D, k, v);
    if (soft && wide) gl.texParameterf(gl.TEXTURE_2D, wide.TEXTURE_MAX_ANISOTROPY_EXT, 8);
    return t;
  };
  const stoneMap = texture(size, size, gl.RGBA8, gl.RGBA, see(picture, Uint8Array), gl.REPEAT, true);
  const signMap = texture(512, 128, gl.R8, gl.RED, see(signs, Uint8Array), gl.CLAMP_TO_EDGE, true);
  [picture, heights, signs].forEach(drop);

  // ---------- the story and its sparks
  const count = small ? 8000 : 20000;
  const scene = list(SCENE), sparks = list(blood.arch_sparks(count));
  see(scene, Float32Array).fill(0);
  blood.arch_begin(...scene.args, ...sparks.args);
  const W = see(scene, Float32Array), S = see(sparks, Float32Array).subarray(CONTROL);
  const homes = new Float32Array(18 * 16);
  const sparkList = gl.createVertexArray();
  gl.bindVertexArray(sparkList);
  const sparkData = buffer(gl.ARRAY_BUFFER, S, gl.DYNAMIC_DRAW);
  gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 4, gl.FLOAT, false, 32, 0);
  gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 1, gl.FLOAT, false, 32, 28);
  const nothing = gl.createVertexArray();

  // ---------- where it is drawn: a sharp HDR picture, its glow in shrinking steps, and a shadow map
  const target = (t, kind = gl.COLOR_ATTACHMENT0) => { const f = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, f); gl.framebufferTexture2D(gl.FRAMEBUFFER, kind, gl.TEXTURE_2D, t, 0); return f; };
  const shade = small ? 1024 : 2048;
  const shadowMap = texture(shade, shade, gl.DEPTH_COMPONENT24, gl.DEPTH_COMPONENT, null, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_COMPARE_MODE, gl.COMPARE_REF_TO_TEXTURE);
  const shadowTarget = target(shadowMap, gl.DEPTH_ATTACHMENT);
  // Small pixels hide jagged edges by themselves.
  const samples = Math.min(devicePixelRatio >= 1.5 ? 2 : 4, gl.getInternalformatParameter(gl.RENDERBUFFER, gl.RGBA16F, gl.SAMPLES)[0] ?? 0);
  let w = 0, h = 0, sharp = 1, old = [], main, flat, steps, glowing = true;
  const measure = () => {
    const box = [canvas.clientWidth, canvas.clientHeight], k = Math.min(devicePixelRatio, small ? 1.6 : 1.75) * sharp;
    w = canvas.width = Math.max(8, Math.round(box[0] * k)); h = canvas.height = Math.max(8, Math.round(box[1] * k));
    [W[INPUT + 2], W[INPUT + 3]] = box;
    old.forEach((f) => f()); old = [];
    const hold = (iw, ih) => { const t = texture(iw, ih, gl.RGBA16F, gl.RGBA, null, gl.CLAMP_TO_EDGE), f = target(t); old.push(() => { gl.deleteTexture(t); gl.deleteFramebuffer(f); }); return { t, f, w: iw, h: ih }; };
    flat = hold(w, h);
    const f = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, f);
    for (const [kind, spot] of [[gl.RGBA16F, gl.COLOR_ATTACHMENT0], [gl.DEPTH_COMPONENT24, gl.DEPTH_ATTACHMENT]]) {
      const r = gl.createRenderbuffer();
      gl.bindRenderbuffer(gl.RENDERBUFFER, r); gl.renderbufferStorageMultisample(gl.RENDERBUFFER, samples, kind, w, h);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, spot, gl.RENDERBUFFER, r); old.push(() => gl.deleteRenderbuffer(r));
    }
    if (gl.checkFramebufferStatus(gl.FRAMEBUFFER) !== gl.FRAMEBUFFER_COMPLETE) throw new Error('this HDR format can’t be drawn to');
    old.push(() => gl.deleteFramebuffer(f)); main = { f, w, h };
    steps = [];
    for (let i = 1; i <= 6; i++) steps.push(hold(Math.max(2, w >> i), Math.max(2, h >> i)));
  };

  // Wait for the programs without holding up the page, then find where their inputs are.
  for (const { p } of Object.values(programs)) while (side && !gl.getProgramParameter(p, side.COMPLETION_STATUS_KHR)) await new Promise((ok) => setTimeout(ok, 10));
  for (const [name, it] of Object.entries(programs)) {
    if (!gl.getProgramParameter(it.p, gl.LINK_STATUS)) throw new Error(`${name}: ${gl.getProgramInfoLog(it.p)} ${gl.getAttachedShaders(it.p).map((s) => gl.getShaderInfoLog(s)).join(' ')}`);
    for (let i = 0; i < gl.getProgramParameter(it.p, gl.ACTIVE_UNIFORMS); i++) { const n = gl.getActiveUniform(it.p, i).name.replace('[0]', ''); it.at[n] = gl.getUniformLocation(it.p, n); }
    gl.useProgram(it.p);
    [['uTex', 0], ['uStone', 1], ['uSigns', 2], ['uShadow', 3], ['uBloom', 4]].forEach(([n, i]) => it.at[n] && gl.uniform1i(it.at[n], i));
    // Half the size of a pillar stone and of a wedge: see half_of in shapes.blood.
    it.at.uHalf && gl.uniform4f(it.at.uHalf, 0.575, 0.4065, ((Math.PI / 2 - 0.17) / 5) * 5.15 * 0.25 - 0.006, 0.575);
    if (side) continue;
    await breathe();
  }
  const bind = (i, t) => { gl.activeTexture(gl.TEXTURE0 + i); gl.bindTexture(gl.TEXTURE_2D, t); };

  // ---------- one picture
  const use = (name) => {
    const { p, at } = programs[name];
    gl.useProgram(p);
    if (at.W) gl.uniform4fv(at.W, W, 0, 128);
    if (at.M) gl.uniformMatrix4fv(at.M, false, W, MATRICES, 320);
    if (at.S) gl.uniform4fv(at.S, W, STONE, 80);
    if (at.uPx) gl.uniform1f(at.uPx, h);
    return at;
  };
  const part = (i, kind = gl.TRIANGLES) => gl.drawElements(kind, parts[i * 2 + 1], gl.UNSIGNED_INT, parts[i * 2] * 4);
  const crowd = (i, n) => gl.drawElementsInstanced(gl.TRIANGLES, parts[i * 2 + 1], gl.UNSIGNED_INT, parts[i * 2] * 4, n);
  // The mod with a problem is the third stone once more, in its own place.
  const badOne = (name) => {
    const at = programs[name].at.uBad, n = parts[5] / 18;
    gl.uniform1i(at, 1); gl.drawElements(gl.TRIANGLES, n, gl.UNSIGNED_INT, (parts[4] + n * 2) * 4); gl.uniform1i(at, 0);
  };
  const onto = (t) => { gl.bindFramebuffer(gl.FRAMEBUFFER, t?.f ?? null); gl.viewport(0, 0, t?.w ?? w, t?.h ?? h); };
  const cover = (name, from, to) => { const at = use(name); if (from) bind(0, from); onto(to); gl.drawArrays(gl.TRIANGLES, 0, 3); return at; };
  function draw() {
    gl.bindBuffer(gl.ARRAY_BUFFER, sparkData); gl.bufferSubData(gl.ARRAY_BUFFER, 0, S);
    gl.disable(gl.BLEND); gl.enable(gl.DEPTH_TEST); gl.depthMask(true); gl.depthFunc(gl.LEQUAL);
    bind(0, null); bind(4, null); bind(3, null); bind(1, stoneMap); bind(2, signMap);

    onto({ f: shadowTarget, w: shade, h: shade }); gl.clear(gl.DEPTH_BUFFER_BIT);
    gl.enable(gl.POLYGON_OFFSET_FILL); gl.polygonOffset(1.5, 3);
    gl.bindVertexArray(shapes); use('stoneShadow'); part(2); part(3); badOne('stoneShadow');
    use('worldShadow'); part(1);
    gl.bindVertexArray(trees); use('treeShadow'); crowd(5, many[0]);
    gl.disable(gl.POLYGON_OFFSET_FILL);

    onto(main); gl.clear(gl.DEPTH_BUFFER_BIT); bind(3, shadowMap);
    gl.bindVertexArray(shapes); use('stone'); part(2);
    badOne('stone');
    use('key'); part(3); use('world'); part(0); part(1);
    gl.bindVertexArray(trees); use('tree'); crowd(5, many[0]); crowd(6, many[0]);
    if (W[49] > 0) { gl.bindVertexArray(grass); use('grass'); crowd(7, many[1]); gl.bindVertexArray(flowers); use('flower'); gl.drawArrays(gl.POINTS, 0, many[2]); }
    gl.bindVertexArray(nothing); use('sky'); gl.drawArrays(gl.TRIANGLES, 0, 3);

    gl.enable(gl.BLEND); gl.depthMask(false); gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    if (W[54] > 0) { use('bird'); gl.drawArraysInstanced(gl.TRIANGLES, 0, 6, 16); }
    gl.bindVertexArray(shapes); const g = use('ghost'); gl.uniformMatrix4fv(g.H, false, homes); gl.uniform1fv(g.G, W, WAITING, 18); part(4, gl.LINES);
    gl.bindVertexArray(sparkList); use('spark'); gl.drawArrays(gl.POINTS, 0, count);
    gl.disable(gl.BLEND); gl.disable(gl.DEPTH_TEST);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, main.f); gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, flat.f);
    gl.blitFramebuffer(0, 0, w, h, 0, 0, w, h, gl.COLOR_BUFFER_BIT, gl.NEAREST);

    gl.bindVertexArray(nothing);
    if (glowing) {
      cover('bright', flat.t, steps[0]);
      for (let i = 1; i < 6; i++) cover('down', steps[i - 1].t, steps[i]);
      gl.enable(gl.BLEND); gl.blendFunc(gl.ONE, gl.ONE);
      const k = use('up').uK;
      for (let i = 5; i > 0; i--) { gl.uniform1f(k, [0, 0.9, 0.85, 0.8, 0.7, 0.6][i]); bind(0, steps[i].t); onto(steps[i - 1]); gl.drawArrays(gl.TRIANGLES, 0, 3); }
      gl.disable(gl.BLEND);
    }
    bind(4, steps[0].t); const f = use('finish'); gl.uniform1f(f.uRays, small ? 0 : 1); gl.uniform2f(f.uSize, w, h); cover('finish', flat.t, null);
  }

  // ---------- the page
  const dots = $('[data-dots]');
  dots.innerHTML = caps.map(() => '<i></i>').join('');
  let label = 0;
  const words = () => {
    caps.forEach((el, i) => {
      const o = W[WORDS + i * 2];
      el.style.opacity = o; el.style.visibility = o > 0.01 ? 'visible' : 'hidden'; el.style.setProperty('--y', `${W[WORDS + i * 2 + 1]}px`);
      dots.children[i].classList.toggle('on', i === W[DOT]);
    });
    if (W[BUTTON] !== label) { label = W[BUTTON]; boom.textContent = LABELS[label]; boom.disabled = label === 1 || label === 2; }
  };
  const scrolled = () => {
    const box = root.getBoundingClientRect(), top = parseFloat(getComputedStyle(stage).top) || 0;
    return (top - box.top) / (box.height - stage.offsetHeight);
  };
  const frame = (dt) => { W[INPUT + 1] = dt; blood.arch_frame(...scene.args, ...sparks.args); W[INPUT + 6] = W[INPUT + 7] = 0; };
  addEventListener('pointermove', (ev) => { W[INPUT + 4] = ev.clientX / innerWidth - 0.5; W[INPUT + 5] = ev.clientY / innerHeight - 0.5; }, { passive: true });
  boom.addEventListener('click', () => { W[INPUT + 6] = 1; });

  // The ghosts stand where the stones end up, so ask Blood for the last picture once.
  measure(); addEventListener('resize', measure);
  W[INPUT] = 1; W[INPUT + 7] = 1; frame(0); homes.set(W.subarray(MATRICES, MATRICES + 288));
  W[INPUT] = scrolled(); W[INPUT + 7] = 1; frame(0); words(); draw();

  // Draw only while it can be seen.
  let seen = true, before = performance.now(), pace = 1 / 60, next = before + 3000;
  new IntersectionObserver(([en]) => { seen = en.isIntersecting; before = performance.now(); }).observe(stage);
  canvas.addEventListener('webglcontextlost', () => { seen = false; root.classList.remove('story'); });
  const loop = (now) => {
    requestAnimationFrame(loop);
    if (!seen || window.arch.hold) return;
    const dt = Math.min(Math.max(now - before, 0) / 1000, 0.1);
    before = now; W[INPUT] = scrolled(); frame(dt); words(); draw();
    // A slow graphics card gets a softer picture instead of a jerky one.
    pace += (dt - pace) * 0.05;
    if (pace > 0.026 && now > next) {
      next = now + 1500;
      if (sharp > 0.5) { sharp *= 0.8; measure(); } else glowing = false;
    }
  };
  window.arch = { hold: false, go: (x, n = 60) => { for (let i = n; i >= 0; i--) { W[INPUT] = (x - i * 0.006) / 8; W[INPUT + 7] = 1; frame(1 / 30); } words(); draw(); } };
  requestAnimationFrame(loop);
}
