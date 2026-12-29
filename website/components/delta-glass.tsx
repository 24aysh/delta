"use client"

import { useEffect, useRef } from "react"

import { cn } from "@/lib/utils"

const VERTEX = `#version 300 es
in vec2 corner;
void main() { gl_Position = vec4(corner, 0.0, 1.0); }`

/**
 * Light behind fluted glass. The ribs of the glass run parallel to the two sides of a triangle, so
 * they form one delta inside the other, and each rib shifts what is behind it a little.
 */
const FRAGMENT = `#version 300 es
precision highp float;

uniform vec2 size;      // of the canvas, in CSS pixels
uniform float density;  // device pixels per CSS pixel
uniform float time;
uniform float bloom;    // 0: dark, 1: the light has reached the bottom
uniform vec2 apex;      // CSS pixels
uniform float spread;   // half of the angle at the apex, in radians
uniform float rib;      // width of a rib, in CSS pixels
uniform float reach;    // how far the light goes down, in CSS pixels
uniform float band;     // how wide its colors are, in CSS pixels
out vec4 result;

const vec3 PAPER = vec3(0.945, 0.945, 0.937);
const vec3 AMBER = vec3(0.984, 0.706, 0.361);
const vec3 EMBER = vec3(1.000, 0.478, 0.196);
const vec3 IRIS = vec3(0.235, 0.196, 0.961);

float hash(vec2 p) { return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453); }

float noise(vec2 p) {
  vec2 i = floor(p), f = fract(p);
  f = f * f * (3.0 - 2.0 * f);
  return mix(mix(hash(i), hash(i + vec2(1, 0)), f.x),
             mix(hash(i + vec2(0, 1)), hash(i + vec2(1, 1)), f.x), f.y);
}

// How much of the light arrives. depth: from the edge inwards, down: along the edge.
vec3 light(vec3 ground, float depth, float down, float side) {
  float drift = time * 0.06;
  float sway = noise(vec2(down * 1.7 - drift, side * 0.9 + depth * 0.6 + drift * 0.5)) - 0.5;
  float swell = noise(vec2(side * 0.8 + drift * 0.8, down * 1.1 + drift)) - 0.5;
  float d = depth + sway * 0.75;

  float falls = smoothstep(0.02, 0.34, down) * (1.0 - smoothstep(0.86, 1.12, down));
  falls *= smoothstep(down - 0.3, down + 0.02, bloom * 1.32);
  float strong = falls * clamp(0.93 + side * 0.09 + swell * 0.4, 0.0, 1.0);

  vec3 c = ground;
  c = mix(c, vec3(1.0), smoothstep(-0.42, 0.12, d) * falls * 0.92);
  c = mix(c, AMBER, smoothstep(0.02, 0.30, d) * (1.0 - smoothstep(0.34, 0.62, d)) * strong * 0.85);
  c = mix(c, EMBER, smoothstep(0.12, 0.44, d) * (1.0 - smoothstep(0.66, 1.02, d)) * strong);
  c = mix(c, IRIS, smoothstep(0.56, 1.0, d + swell * 0.3) * (1.0 - smoothstep(1.3, 1.75, d)) * strong);
  c = mix(c, vec3(1.0), smoothstep(1.35, 1.8, d) * strong * 0.8);
  return c;
}

void main() {
  vec2 p = vec2(gl_FragCoord.x, size.y * density - gl_FragCoord.y) / density - apex;
  // Both sides differ a little, but pass into each other in the middle.
  float side = clamp(p.x / (rib * 3.0), -1.0, 1.0);
  float across = abs(p.x) * cos(spread) - p.y * sin(spread);
  float along = abs(p.x) * sin(spread) + p.y * cos(spread);

  float at = across / rib;
  float inRib = fract(at);
  float bent = across + (inRib - 0.5) * rib * 1.9;
  vec3 c = light(PAPER, -bent / band, along * cos(spread) / reach, side);

  // The edges of the ribs catch some light, also a little outside of the delta.
  float edge = min(inRib, 1.0 - inRib) * rib;
  float line = 1.0 - smoothstep(0.0, 1.1, edge);
  float near = 1.0 - smoothstep(0.0, band * 4.5, across);
  float shown = smoothstep(0.0, 0.3, along / reach) * (1.0 - smoothstep(0.7, 1.05, p.y / reach));
  c = mix(c, vec3(1.0), line * near * shown * bloom * 0.62);
  c += (inRib - 0.5) * 0.035 * step(across, 0.0) * shown;

  c += (hash(gl_FragCoord.xy + fract(time) * 61.0) - 0.5) * 0.022;
  result = vec4(c, 1.0);
}`

type Look = {
  /** The tip of the delta: a fraction of the width, and pixels from the top. */
  apex: [number, number]
  /** Half of the angle at the tip, in degrees. */
  spread: number
  rib: number
  /** How far down the light goes, as a fraction of the height. */
  reach: number
  /** The width of its colors, in pixels. */
  band: number
}

function build(gl: WebGL2RenderingContext) {
  const program = gl.createProgram()
  for (const [type, source] of [
    [gl.VERTEX_SHADER, VERTEX],
    [gl.FRAGMENT_SHADER, FRAGMENT],
  ] as const) {
    const shader = gl.createShader(type)
    if (!shader) return null
    gl.shaderSource(shader, source)
    gl.compileShader(shader)
    gl.attachShader(program, shader)
  }
  gl.linkProgram(program)
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    console.error("The glass could not be drawn:", gl.getProgramInfoLog(program))
    return null
  }
  gl.useProgram(program)
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer())
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW)
  gl.enableVertexAttribArray(gl.getAttribLocation(program, "corner"))
  gl.vertexAttribPointer(gl.getAttribLocation(program, "corner"), 2, gl.FLOAT, false, 0, 0)
  return program
}

export function DeltaGlass({
  look,
  narrow = look,
  className,
}: {
  look: Look
  /** The look on phones. */
  narrow?: Look
  className?: string
}) {
  const ref = useRef<HTMLCanvasElement>(null)

  useEffect(() => {
    const canvas = ref.current
    const gl = canvas?.getContext("webgl2", { antialias: false, powerPreference: "low-power" })
    const program = gl && build(gl)
    // Without WebGL the plain background stays, which is fine too.
    if (!canvas || !gl || !program) return

    const set = (name: string, ...v: number[]) => {
      const at = gl.getUniformLocation(program, name)
      if (v.length === 2) gl.uniform2f(at, v[0], v[1])
      else gl.uniform1f(at, v[0])
    }
    const still = window.matchMedia("(prefers-reduced-motion: reduce)")
    let frame = 0
    let visible = false
    let clock = 0
    let before = 0

    const draw = () => {
      set("time", still.matches ? 24 : 24 + clock)
      set("bloom", still.matches ? 1 : 1 - Math.pow(1 - Math.min(clock / 2.4, 1), 3))
      gl.drawArrays(gl.TRIANGLES, 0, 3)
      canvas.style.opacity = "1"
    }
    const tick = (now: number) => {
      // After a pause the light goes on where it was, instead of jumping.
      clock += Math.min((now - before) / 1000, 0.05)
      before = now
      draw()
      frame = requestAnimationFrame(tick)
    }
    const update = () => {
      cancelAnimationFrame(frame)
      if (still.matches) draw()
      else if (visible) {
        before = performance.now()
        frame = requestAnimationFrame(tick)
      }
    }

    const resize = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect
      if (!width || !height) return
      const density = Math.min(window.devicePixelRatio, 1.5)
      const { apex, spread, rib, reach, band } = width < 1152 ? narrow : look
      canvas.width = Math.round(width * density)
      canvas.height = Math.round(height * density)
      gl.viewport(0, 0, canvas.width, canvas.height)
      set("size", width, height)
      set("density", density)
      set("apex", apex[0] * width, apex[1])
      set("spread", (spread * Math.PI) / 180)
      set("rib", rib)
      set("reach", reach * height)
      set("band", band)
      draw()
    })
    const seen = new IntersectionObserver(([entry]) => {
      visible = entry.isIntersecting
      update()
    })
    resize.observe(canvas)
    seen.observe(canvas)
    still.addEventListener("change", update)
    return () => {
      cancelAnimationFrame(frame)
      resize.disconnect()
      seen.disconnect()
      still.removeEventListener("change", update)
    }
  }, [look, narrow])

  return (
    <canvas
      ref={ref}
      aria-hidden
      className={cn(
        "pointer-events-none absolute inset-0 -z-10 size-full opacity-0 transition-opacity duration-500",
        className
      )}
    />
  )
}
