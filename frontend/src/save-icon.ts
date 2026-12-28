// PS2 saves' icons, turning and animated as in the console's browser, over
// the stills the lists come with (`ps2icon.rs` makes both). One WebGL
// canvas draws them all, copied to each one's own: browsers allow few WebGL
// canvases, and a card may have dozens of saves. Without WebGL, or for
// people who asked their system for less motion, the stills stay.

/** Seconds the console takes to turn an icon once around, and its frames a
 * second (PAL, measured in its browser, running here). */
const TURN_S = 15.7;
const FRAMES = 50;
/** The texture's side. */
const TEXTURE = 128;

const VERTEX = `#version 300 es
uniform float turn, centre, reach;
uniform vec3 from[3], colour[3], ambient;
in vec3 at, normal, tint;
in vec2 place;
out vec3 lit;
out vec2 uv;
// The front goes to the left. Models have Y down, and face -Z.
vec3 turned(vec3 v) {
  float c = cos(turn), s = sin(turn);
  return vec3(v.x * c + v.z * s, v.y, v.z * c - v.x * s);
}
void main() {
  vec3 p = turned(at), n = turned(normal);
  vec3 light = ambient;
  for (int i = 0; i < 3; i++) light += max(dot(from[i], n), 0.0) * colour[i];
  lit = tint * light;
  uv = place;
  gl_Position = vec4(p.x / reach, (centre - p.y) / reach, p.z / (reach * 4.0), 1.0);
}`;

const FRAGMENT = `#version 300 es
precision mediump float;
uniform sampler2D picture;
in vec3 lit;
in vec2 uv;
out vec4 shown;
void main() { shown = vec4(texture(picture, uv).rgb * lit, 1.0); }`;

/** The background: a colour per corner, over the whole picture. */
const BACK_VERTEX = `#version 300 es
uniform vec3 corner[4];
out vec3 lit;
void main() {
  vec2 p = vec2(gl_VertexID & 1, gl_VertexID >> 1);
  lit = corner[gl_VertexID];
  gl_Position = vec4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
}`;
const BACK_FRAGMENT = `#version 300 es
precision mediump float;
in vec3 lit;
out vec4 shown;
void main() { shown = vec4(lit, 1.0); }`;

/** An icon's model, as `ps2icon::model` writes it. */
interface Model {
  vertices: number;
  /** In animation frames, and how many pass per console frame. */
  length: number;
  speed: number;
  centre: number;
  reach: number;
  corners: Float32Array;
  from: Float32Array;
  colour: Float32Array;
  ambient: Float32Array;
  /** Each shape's weight over time: times and weights. */
  keys: Float32Array[];
  /** 8 a vertex: normal, place in the texture, colour. */
  shared: Float32Array;
  /** Shape by shape, 3 a vertex. */
  places: Int16Array;
  texture: Uint16Array | null;
}

function read(bytes: Uint8Array): Model {
  // Its own copy: arrays of numbers start at multiples of their size.
  const b = bytes.slice().buffer;
  const [vertices, shapes, textured] = new Uint32Array(b, 0, 3) as unknown as [number, number, number];
  const counts = new Uint32Array(b, 12, shapes);
  let at = 12 + 4 * shapes;
  const floats = (n: number) => {
    const f = new Float32Array(b, at, n);
    at += 4 * n;
    return f;
  };
  const [length, speed, centre, reach] = floats(4) as unknown as [number, number, number, number];
  const corners = floats(12);
  const from = floats(9);
  const colour = floats(9);
  const ambient = floats(3);
  const keys = Array.from(counts, (n) => floats(2 * n));
  const shared = floats(8 * vertices);
  const places = new Int16Array(b, at, 3 * vertices * shapes);
  at += Math.ceil(places.byteLength / 4) * 4;
  return {
    ...{ vertices, length, speed, centre, reach, corners, from, colour, ambient, keys, shared, places },
    texture: textured ? new Uint16Array(b, at, TEXTURE * TEXTURE) : null,
  };
}

/** A shape's weight at `time`: between two keys, in proportion. */
function weight(keys: Float32Array, time: number): number {
  let n = 0;
  while (2 * n < keys.length && keys[2 * n]! <= time) n++;
  if (keys.length === 0) return 0;
  if (n === 0) return keys[1]!;
  const [t0, w0] = [keys[2 * n - 2]!, keys[2 * n - 1]!];
  if (2 * n === keys.length) return w0;
  return w0 + ((keys[2 * n + 1]! - w0) * (time - t0)) / (keys[2 * n]! - t0);
}

/** An icon on the page. */
interface Shown {
  model: Model;
  still: HTMLElement;
  canvas: HTMLCanvasElement;
  to: CanvasRenderingContext2D;
  /** When it was first drawn, in seconds: it starts as its still. */
  since: number | null;
  /** Its vertices' places now, for the GPU. */
  now: Float32Array;
  array: WebGLVertexArrayObject;
  buffers: WebGLBuffer[];
  texture: WebGLTexture;
  visible: boolean;
}

class Renderer {
  private readonly canvas = document.createElement("canvas");
  private readonly gl: WebGL2RenderingContext;
  private readonly program: WebGLProgram;
  private readonly back: WebGLProgram;
  private readonly places = new Map<string, WebGLUniformLocation | null>();
  private shown: Shown[] = [];
  private running = false;
  private lost = false;
  /** Icons turn while seen only. */
  private readonly seen = new IntersectionObserver((entries) => {
    for (const e of entries) for (const s of this.shown) if (s.canvas === e.target) s.visible = e.isIntersecting;
  });

  constructor() {
    const gl = this.canvas.getContext("webgl2", { antialias: true, powerPreference: "low-power" });
    if (!gl) throw new Error("no WebGL");
    this.gl = gl;
    this.canvas.width = this.canvas.height = Math.min(192, Math.round(48 * Math.max(1, devicePixelRatio)));
    this.canvas.addEventListener("webglcontextlost", () => (this.lost = true));
    this.program = this.link(VERTEX, FRAGMENT);
    this.back = this.link(BACK_VERTEX, BACK_FRAGMENT);
  }

  get dead() {
    return this.lost;
  }

  private link(vertex: string, fragment: string): WebGLProgram {
    const gl = this.gl;
    const program = gl.createProgram();
    for (const [kind, text] of [
      [gl.VERTEX_SHADER, vertex],
      [gl.FRAGMENT_SHADER, fragment],
    ] as const) {
      const shader = gl.createShader(kind)!;
      gl.shaderSource(shader, text);
      gl.compileShader(shader);
      gl.attachShader(program, shader);
    }
    ["at", "normal", "tint", "place"].forEach((name, n) => gl.bindAttribLocation(program, n, name));
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program) ?? "a shader failed");
    return program;
  }

  private uniform(name: string, program = this.program) {
    let at = this.places.get(name);
    if (at === undefined) this.places.set(name, (at = this.gl.getUniformLocation(program, name)));
    return at;
  }

  /** Shows `model` in the place of `still`, from its next picture on. */
  add(still: HTMLElement, model: Model) {
    const gl = this.gl;
    const canvas = document.createElement("canvas");
    canvas.className = still.className;
    canvas.width = canvas.height = this.canvas.width;
    const to = canvas.getContext("2d", { alpha: false });
    if (!to) return;
    const array = gl.createVertexArray();
    gl.bindVertexArray(array);
    const now = new Float32Array(3 * model.vertices);
    const moving = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, moving);
    gl.bufferData(gl.ARRAY_BUFFER, now.byteLength, gl.DYNAMIC_DRAW);
    gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 0, 0);
    const shared = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, shared);
    gl.bufferData(gl.ARRAY_BUFFER, model.shared, gl.STATIC_DRAW);
    gl.vertexAttribPointer(1, 3, gl.FLOAT, false, 32, 0);
    gl.vertexAttribPointer(3, 2, gl.FLOAT, false, 32, 12);
    gl.vertexAttribPointer(2, 3, gl.FLOAT, false, 32, 20);
    for (let n = 0; n < 4; n++) gl.enableVertexAttribArray(n);
    const texture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, texture);
    const side = model.texture ? TEXTURE : 1;
    const pixels = new Uint8Array(4 * side * side).fill(255);
    model.texture?.forEach((p, n) => {
      for (let c = 0; c < 3; c++) pixels[4 * n + c] = (((p >> (5 * c)) & 31) * 255) / 31;
    });
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, side, side, 0, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
    gl.generateMipmap(gl.TEXTURE_2D);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
    this.shown.push({ model, still, canvas, to, since: null, now, array, buffers: [moving, shared], texture, visible: true });
    if (!this.running) {
      this.running = true;
      requestAnimationFrame(this.frame);
    }
  }

  private readonly frame = (ms: number) => {
    // The list was drawn again, or left.
    this.shown = this.shown.filter((s) => {
      if (s.canvas.isConnected || s.still.isConnected) return true;
      this.seen.unobserve(s.canvas);
      this.gl.deleteVertexArray(s.array);
      for (const b of s.buffers) this.gl.deleteBuffer(b);
      this.gl.deleteTexture(s.texture);
      return false;
    });
    if (this.lost || this.shown.length === 0) {
      this.running = false;
      return;
    }
    for (const s of this.shown) if (s.visible) this.draw(s, ms / 1000);
    requestAnimationFrame(this.frame);
  };

  private draw(s: Shown, clock: number) {
    const first = s.since === null;
    const seconds = clock - (s.since ??= clock);
    const { gl } = this;
    const m = s.model;
    const time = (seconds * FRAMES * m.speed) % m.length;
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.clear(gl.DEPTH_BUFFER_BIT);
    gl.disable(gl.DEPTH_TEST);
    gl.useProgram(this.back);
    gl.uniform3fv(this.uniform("corner", this.back), m.corners);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);

    gl.enable(gl.DEPTH_TEST);
    gl.useProgram(this.program);
    gl.bindVertexArray(s.array);
    if (first || m.keys.some((k) => k.length > 2)) this.place(s, time);
    gl.bindTexture(gl.TEXTURE_2D, s.texture);
    gl.uniform1f(this.uniform("turn"), (2 * Math.PI * seconds) / TURN_S);
    gl.uniform1f(this.uniform("centre"), m.centre);
    gl.uniform1f(this.uniform("reach"), m.reach);
    gl.uniform3fv(this.uniform("from"), m.from);
    gl.uniform3fv(this.uniform("colour"), m.colour);
    gl.uniform3fv(this.uniform("ambient"), m.ambient);
    gl.drawArrays(gl.TRIANGLES, 0, m.vertices);
    s.to.drawImage(this.canvas, 0, 0);
    if (s.still.isConnected) {
      s.still.replaceWith(s.canvas);
      this.seen.observe(s.canvas);
    }
  }

  /** The vertices' places at `time`: the shapes, blended. */
  private place(s: Shown, time: number) {
    const { vertices, keys, places } = s.model;
    s.now.fill(0);
    keys.forEach((k, shape) => {
      const w = weight(k, time) / 4096;
      if (w === 0) return;
      const from = 3 * vertices * shape;
      for (let i = 0; i < s.now.length; i++) s.now[i]! += w * places[from + i]!;
    });
    this.gl.bindBuffer(this.gl.ARRAY_BUFFER, s.buffers[0]!);
    this.gl.bufferSubData(this.gl.ARRAY_BUFFER, 0, s.now);
  }
}

let renderer: Renderer | null = null;

/** Sets a card's icons in motion, once its list of saves is seen; `load`:
 * the card's icons (`ps2::icons`). `stills`: by their save's name. */
export function animate(list: HTMLElement, stills: Map<string, HTMLElement>, load: () => Promise<Uint8Array>) {
  if (stills.size === 0 || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const start = async () => {
    const bytes = await load();
    if (!renderer || renderer.dead) renderer = new Renderer();
    const lengths = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let at = 0;
    const part = () => {
      const n = lengths.getUint32(at, true);
      const p = bytes.subarray(at + 4, at + 4 + n);
      at += 4 + Math.ceil(n / 4) * 4;
      return p;
    };
    while (at < bytes.length) {
      const still = stills.get(new TextDecoder().decode(part()));
      const model = part();
      if (still?.isConnected) renderer.add(still, read(model));
    }
  };
  const seen = new IntersectionObserver((entries) => {
    if (!entries.some((e) => e.isIntersecting)) return;
    seen.disconnect();
    start().catch((e: unknown) => console.warn("The icons stay still:", e));
  });
  seen.observe(list);
}
