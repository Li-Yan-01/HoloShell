// The globe, drawn by the graphics card. Turning it only changes a few numbers,
// where a 2D canvas would draw every dot again on each frame.

import { geoGraticule10 } from "d3-geo";

export interface GlobeView {
  /** Size of the map in CSS pixels, and pixels drawn for each of them. */
  width: number;
  height: number;
  ratio: number;
  radius: number;
  /** Side of a land dot. */
  dot: number;
  /** The point facing the viewer, in degrees. */
  lon: number;
  lat: number;
}

export interface Globe {
  canvas: HTMLCanvasElement;
  /**
   * False once the graphics context is gone and a new globe is needed.
   * `again` draws even what is thought to be on the canvas already.
   */
  draw(view: GlobeView, again?: boolean): boolean;
  release(): void;
}

const RAD = Math.PI / 180;

/** A place on the unit sphere. */
const place = (lon: number, lat: number) => [
  Math.cos(lat * RAD) * Math.cos(lon * RAD),
  Math.cos(lat * RAD) * Math.sin(lon * RAD),
  Math.sin(lat * RAD),
];

/** Dots and grid lines: turned towards the viewer, hidden on the far side. */
const TURNED = `
attribute vec3 at;
uniform vec3 east, north, toward;
uniform vec2 centre, size;
uniform float radius, side;
varying float facing;
void main() {
  facing = dot(at, toward);
  vec2 screen = centre + radius * vec2(dot(at, east), -dot(at, north));
  gl_Position = vec4(screen / size * vec2(2.0, -2.0) + vec2(-1.0, 1.0), 0.0, 1.0);
  gl_PointSize = side;
}`;

const PLAIN = `
precision highp float;
uniform vec4 colour;
varying float facing;
void main() {
  if (facing < 0.0) discard;
  gl_FragColor = colour;
}`;

const COVER = `
attribute vec2 corner;
void main() {
  gl_Position = vec4(corner, 0.0, 1.0);
}`;

/** The sphere, its rim and the ring of ticks around it, pixel by pixel. */
const SPHERE = `
precision highp float;
uniform vec2 centre;
uniform float radius, ratio, height;
const vec3 accent = vec3(0.431, 0.906, 0.718);
vec4 over(vec4 top, vec4 below) {
  return top + below * (1.0 - top.a);
}
void main() {
  vec2 point = vec2(gl_FragCoord.x, height - gl_FragCoord.y) / ratio;
  vec2 from = point - centre;
  float far = length(from);
  float ring = radius * 1.12;
  if (far > ring + 4.0) discard;
  // Lit from the upper left.
  float shade = clamp((length(from + vec2(radius * 0.3)) - radius * 0.1) / (radius * 0.9), 0.0, 1.0);
  vec3 sea = mix(vec3(0.063, 0.149, 0.176), vec3(0.031, 0.071, 0.090), shade);
  vec4 colour = vec4(sea, 1.0) * clamp(radius - far + 0.5, 0.0, 1.0);
  float edge = abs(far - radius);
  colour = over(vec4(accent, 1.0) * clamp(4.0 - edge, 0.0, 1.0) * 0.08, colour);
  colour = over(vec4(accent, 1.0) * clamp(1.1 - edge, 0.0, 1.0) * 0.5, colour);
  if (mod((atan(from.y, from.x) + 3.14159265) * ring, 8.0) < 1.0) {
    colour = over(vec4(accent, 1.0) * clamp(3.5 - abs(far - ring), 0.0, 1.0) * 0.28, colour);
  }
  gl_FragColor = colour;
}`;

export function createGlobe(land: readonly { lon: number; lat: number }[]): Globe | null {
  const canvas = document.createElement("canvas");
  const gl = canvas.getContext("webgl", {
    antialias: false,
    depth: false,
    powerPreference: "low-power",
  });
  if (!gl) return null;

  const program = (vertex: string, fragment: string) => {
    const linked = gl.createProgram()!;
    for (const [type, source] of [
      [gl.VERTEX_SHADER, vertex],
      [gl.FRAGMENT_SHADER, fragment],
    ] as const) {
      const shader = gl.createShader(type)!;
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      gl.attachShader(linked, shader);
    }
    gl.linkProgram(linked);
    return gl.getProgramParameter(linked, gl.LINK_STATUS) ? linked : null;
  };
  const turned = program(TURNED, PLAIN);
  const sphere = program(COVER, SPHERE);
  if (!turned || !sphere) return null;

  const upload = (values: number[]) => {
    const buffer = gl.createBuffer()!;
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(values), gl.STATIC_DRAW);
    return buffer;
  };
  // One triangle that covers the canvas.
  const corners = upload([-1, -1, 3, -1, -1, 3]);
  const dots = upload(land.flatMap(({ lon, lat }) => place(lon, lat)));
  // The grid as separate short segments: its meridians come as few points far
  // apart, and a straight segment between two of them would cut through.
  const segments = geoGraticule10().coordinates.flatMap((line) =>
    line.slice(1).flatMap(([lon, lat], i) => {
      const [fromLon, fromLat] = line[i];
      const pieces = Math.max(1, Math.ceil(Math.max(Math.abs(lon - fromLon), Math.abs(lat - fromLat)) / 3));
      const along = (t: number) => place(fromLon + (lon - fromLon) * t, fromLat + (lat - fromLat) * t);
      return Array.from({ length: pieces }, (_, k) => [...along(k / pieces), ...along((k + 1) / pieces)]).flat();
    }),
  );
  const grid = upload(segments);

  // Looked up once: each lookup is a question to another process and a wait for its answer.
  const places = new Map<string, WebGLUniformLocation | null>();
  const uniform = (of: WebGLProgram, name: string) => {
    const key = `${of === turned ? "turned" : "sphere"} ${name}`;
    if (!places.has(key)) places.set(key, gl.getUniformLocation(of, name));
    return places.get(key)!;
  };
  const at = gl.getAttribLocation(turned, "at");
  const corner = gl.getAttribLocation(sphere, "corner");
  // Colours carry their opacity already, as the canvas expects.
  gl.enable(gl.BLEND);
  gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
  const accent = (opacity: number) => [0.431 * opacity, 0.906 * opacity, 0.718 * opacity, opacity] as const;

  let drawn = "";
  let placed = "";

  return {
    canvas,
    draw({ width, height, ratio, radius, dot, lon, lat }, again = false) {
      if (gl.isContextLost()) return false;
      // What is on the canvas stays there until something is drawn again.
      const key = [width, height, ratio, radius, lon.toFixed(2), lat.toFixed(2)].join();
      if (key === drawn && !again) return true;
      drawn = key;

      // No larger than the globe with its ring, or than the map: every frame
      // sends the whole canvas to the screen.
      const reach = radius * 1.12 + 6;
      const left = Math.max(0, Math.floor(width / 2 - reach));
      const top = Math.max(0, Math.floor(height / 2 - reach));
      const [centreX, centreY] = [width / 2 - left, height / 2 - top];
      [width, height] = [Math.min(width, Math.ceil(width / 2 + reach)) - left, Math.min(height, Math.ceil(height / 2 + reach)) - top];
      const [wide, high] = [Math.round(width * ratio), Math.round(height * ratio)];
      if (canvas.width !== wide || canvas.height !== high) {
        canvas.width = wide;
        canvas.height = high;
      }
      const place = `inset: ${top}px auto auto ${left}px; width: ${width}px; height: ${height}px`;
      if (place !== placed) canvas.style.cssText = placed = place;
      gl.viewport(0, 0, wide, high);
      gl.clear(gl.COLOR_BUFFER_BIT);

      gl.useProgram(sphere);
      gl.uniform2f(uniform(sphere, "centre"), centreX, centreY);
      gl.uniform1f(uniform(sphere, "radius"), radius);
      gl.uniform1f(uniform(sphere, "ratio"), ratio);
      gl.uniform1f(uniform(sphere, "height"), high);
      gl.bindBuffer(gl.ARRAY_BUFFER, corners);
      gl.enableVertexAttribArray(corner);
      gl.vertexAttribPointer(corner, 2, gl.FLOAT, false, 0, 0);
      gl.drawArrays(gl.TRIANGLES, 0, 3);

      const [lambda, phi] = [lon * RAD, lat * RAD];
      gl.useProgram(turned);
      gl.uniform3f(uniform(turned, "east"), -Math.sin(lambda), Math.cos(lambda), 0);
      gl.uniform3f(
        uniform(turned, "north"),
        -Math.sin(phi) * Math.cos(lambda),
        -Math.sin(phi) * Math.sin(lambda),
        Math.cos(phi),
      );
      gl.uniform3f(
        uniform(turned, "toward"),
        Math.cos(phi) * Math.cos(lambda),
        Math.cos(phi) * Math.sin(lambda),
        Math.sin(phi),
      );
      gl.uniform2f(uniform(turned, "centre"), centreX, centreY);
      gl.uniform2f(uniform(turned, "size"), width, height);
      gl.uniform1f(uniform(turned, "radius"), radius);
      gl.uniform1f(uniform(turned, "side"), Math.max(1, dot * ratio));
      gl.enableVertexAttribArray(at);

      gl.bindBuffer(gl.ARRAY_BUFFER, grid);
      gl.vertexAttribPointer(at, 3, gl.FLOAT, false, 0, 0);
      gl.uniform4f(uniform(turned, "colour"), ...accent(0.07));
      gl.drawArrays(gl.LINES, 0, segments.length / 3);

      gl.bindBuffer(gl.ARRAY_BUFFER, dots);
      gl.vertexAttribPointer(at, 3, gl.FLOAT, false, 0, 0);
      gl.uniform4f(uniform(turned, "colour"), ...accent(0.38));
      gl.drawArrays(gl.POINTS, 0, land.length);
      return true;
    },
    release() {
      // Frees the buffers now, not when the page next cleans up.
      gl.getExtension("WEBGL_lose_context")?.loseContext();
      canvas.remove();
    },
  };
}
