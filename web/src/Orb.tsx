import { Canvas, useFrame, useThree } from "@react-three/fiber";
import { useEffect, useMemo, useRef, type RefObject } from "react";
import * as THREE from "three";
import { BRAND, vec3 } from "./palette";

const noise = /* glsl */ `
// Simplex 3D noise — Ashima Arts / Stefan Gustavson, MIT.
vec4 permute(vec4 x){ return mod(((x*34.0)+1.0)*x, 289.0); }
vec4 taylorInvSqrt(vec4 r){ return 1.79284291400159 - 0.85373472095314 * r; }
float snoise(vec3 v){
  const vec2 C = vec2(1.0/6.0, 1.0/3.0);
  const vec4 D = vec4(0.0, 0.5, 1.0, 2.0);
  vec3 i = floor(v + dot(v, C.yyy));
  vec3 x0 = v - i + dot(i, C.xxx);
  vec3 g = step(x0.yzx, x0.xyz);
  vec3 l = 1.0 - g;
  vec3 i1 = min(g.xyz, l.zxy);
  vec3 i2 = max(g.xyz, l.zxy);
  vec3 x1 = x0 - i1 + C.xxx;
  vec3 x2 = x0 - i2 + 2.0 * C.xxx;
  vec3 x3 = x0 - 1.0 + 3.0 * C.xxx;
  i = mod(i, 289.0);
  vec4 p = permute(permute(permute(
             i.z + vec4(0.0, i1.z, i2.z, 1.0))
           + i.y + vec4(0.0, i1.y, i2.y, 1.0))
           + i.x + vec4(0.0, i1.x, i2.x, 1.0));
  float n_ = 1.0/7.0;
  vec3 ns = n_ * D.wyz - D.xzx;
  vec4 j = p - 49.0 * floor(p * ns.z * ns.z);
  vec4 x_ = floor(j * ns.z);
  vec4 y_ = floor(j - 7.0 * x_);
  vec4 x = x_ * ns.x + ns.yyyy;
  vec4 y = y_ * ns.x + ns.yyyy;
  vec4 h = 1.0 - abs(x) - abs(y);
  vec4 b0 = vec4(x.xy, y.xy);
  vec4 b1 = vec4(x.zw, y.zw);
  vec4 s0 = floor(b0)*2.0 + 1.0;
  vec4 s1 = floor(b1)*2.0 + 1.0;
  vec4 sh = -step(h, vec4(0.0));
  vec4 a0 = b0.xzyw + s0.xzyw*sh.xxyy;
  vec4 a1 = b1.xzyw + s1.xzyw*sh.zzww;
  vec3 p0 = vec3(a0.xy, h.x);
  vec3 p1 = vec3(a0.zw, h.y);
  vec3 p2 = vec3(a1.xy, h.z);
  vec3 p3 = vec3(a1.zw, h.w);
  vec4 norm = taylorInvSqrt(vec4(dot(p0,p0), dot(p1,p1), dot(p2,p2), dot(p3,p3)));
  p0 *= norm.x; p1 *= norm.y; p2 *= norm.z; p3 *= norm.w;
  vec4 m = max(0.6 - vec4(dot(x0,x0), dot(x1,x1), dot(x2,x2), dot(x3,x3)), 0.0);
  m = m * m;
  return 42.0 * dot(m*m, vec4(dot(p0,x0), dot(p1,x1), dot(p2,x2), dot(p3,x3)));
}
`;

const vertexShader = /* glsl */ `
uniform float uTime;
uniform float uClock;
uniform float uActivity;
uniform float uListen;
varying vec3 vNormal;
varying vec3 vView;
${noise}

float field(vec3 dir) {
  float f = 1.35 + uActivity * 1.1;
  return snoise(dir * f + uTime * 0.4) + (0.35 * uActivity) * snoise(dir * f * 2.6 - uTime * 0.65);
}

vec3 displaced(vec3 dir) {
  // Razor-smooth machined sphere while idle; organic motion awakens when generating or typing.
  float ripple = uListen * 0.012 * sin(dir.y * 10.0 - uClock * 8.0) * (1.0 - abs(dir.y));
  return dir * (1.0 + field(dir) * (0.001 + uActivity * 0.044) + ripple);
}

void main() {
  vec3 n = normalize(position);
  vec3 t = normalize(abs(n.y) < 0.99 ? cross(n, vec3(0.0, 1.0, 0.0)) : cross(n, vec3(1.0, 0.0, 0.0)));
  vec3 b = cross(n, t);
  float e = 0.014;
  vec3 p = displaced(n);
  vec3 pt = displaced(normalize(n + t * e));
  vec3 pb = displaced(normalize(n + b * e));
  vNormal = normalize(normalMatrix * cross(pt - p, pb - p));
  vec4 mv = modelViewMatrix * vec4(p, 1.0);
  vView = -mv.xyz;
  gl_Position = projectionMatrix * mv;
}
`;

// Sculpted matte anodized basalt with a warm vermilion crescent rim along the lower-left arc.
// Adapts surface contrast and rim balance between dark obsidian and warm parchment via uDark.
// Status shifts stay disciplined: ember idle/generating, sage on tool work, amber awaiting approval, crimson on error.
const fragmentShader = /* glsl */ `
uniform float uActivity;
uniform float uThinking;
uniform float uClock;
uniform float uWaiting;
uniform float uAction;
uniform float uError;
uniform float uDark;
varying vec3 vNormal;
varying vec3 vView;

void main() {
  vec3 n = normalize(vNormal);
  vec3 v = normalize(vView);
  float facing = max(dot(n, v), 0.0);
  float rim = pow(1.0 - facing, 3.0);
  float edge = pow(1.0 - facing, 5.2);

  // Crisp satin-matte dark basalt lit softly from upper-center-left; zero muddy albedo noise.
  vec3 keyDir = normalize(vec3(-0.24, 0.68, 0.69));
  float diff = max(dot(n, keyDir), 0.0);
  vec3 baseCol = mix(vec3(0.088, 0.083, 0.077), vec3(0.076, 0.071, 0.066), uDark);
  vec3 liftCol = mix(vec3(0.165, 0.156, 0.145), vec3(0.142, 0.134, 0.125), uDark);
  vec3 basalt = baseCol + liftCol * pow(diff, 1.35);

  float spec = pow(max(dot(reflect(-keyDir, n), v), 0.0), 14.0);
  vec3 sheen = vec3(0.98, 0.95, 0.90) * spec * mix(0.082, 0.062, uDark);

  // Clean warm vermilion crescent tightly hugging the lower-left silhouette.
  vec3 emberDir = normalize(vec3(-0.72, -0.69, 0.04));
  float arc = smoothstep(0.16, 0.92, dot(n, emberDir));
  float breath = 0.92 + 0.08 * sin(uClock * 1.15);

  // Subtle stone rim separation on the non-ember edge so the sphere never merges into dark surfaces.
  vec3 contour = mix(vec3(0.14, 0.13, 0.115), vec3(0.18, 0.17, 0.155), uDark)
    * pow(1.0 - facing, 3.8) * (1.0 - arc) * mix(0.24, 0.34, uDark);

  vec3 accent = ${vec3(BRAND.ember)};
  accent = mix(accent, ${vec3(BRAND.sage)}, uAction * 0.65);
  accent = mix(accent, ${vec3(BRAND.amber)}, uWaiting * 0.9);
  accent = mix(accent, ${vec3(BRAND.crimson)}, uError * 0.95);

  float rimGain = mix(1.52, 1.28, uDark);
  float rimStrength = (mix(0.02, 0.04, uDark) + arc * rimGain + uActivity * 0.42 + uThinking * 0.24) * breath;
  vec3 ember = accent * (rim * rimStrength + edge * arc * mix(0.38, 0.26, uDark) * breath);
  vec3 bounce = accent * pow(1.0 - diff, 3.0) * arc * (mix(0.032, 0.052, uDark) + uActivity * 0.065);

  gl_FragColor = vec4(clamp(basalt + sheen + contour + ember + bounce, 0.0, 1.0), 1.0);
}
`;

// Minimal directional ember halo behind the lower-left silhouette.
const haloVertex = /* glsl */ `
varying vec3 vNormal;
varying vec3 vView;
void main() {
  vNormal = normalize(normalMatrix * normal);
  vec4 mv = modelViewMatrix * vec4(position, 1.0);
  vView = -mv.xyz;
  gl_Position = projectionMatrix * mv;
}
`;

const haloFragment = /* glsl */ `
uniform float uActivity;
uniform float uWaiting;
uniform float uAction;
uniform float uError;
uniform float uClock;
uniform float uDark;
varying vec3 vNormal;
varying vec3 vView;
void main() {
  vec3 n = normalize(vNormal);
  float facing = abs(dot(n, normalize(vView)));
  float glow = pow(facing, 2.0);
  vec3 emberDir = normalize(vec3(-0.70, -0.71, 0.0));
  float arc = smoothstep(0.05, 0.92, dot(n, emberDir));
  vec3 c = ${vec3(BRAND.ember)};
  c = mix(c, ${vec3(BRAND.sage)}, uAction * 0.65);
  c = mix(c, ${vec3(BRAND.amber)}, uWaiting * 0.9);
  c = mix(c, ${vec3(BRAND.crimson)}, uError * 0.95);
  float breath = 0.90 + 0.10 * sin(uClock * 1.15);
  float baseAlpha = mix(0.16, 0.28, uDark);
  float alpha = glow * arc * (baseAlpha + uActivity * 0.24 + uWaiting * 0.20) * breath;
  gl_FragColor = vec4(c, alpha);
}
`;

/** Written by the chat as the turn happens, through the helpers below: token pulses, typing, thinking, tools, approvals and failures. */
export type OrbSignal = { pulse: number; listen: number; thinking: boolean; tool: boolean; waiting: boolean; error: boolean };

export const newSignal = (): OrbSignal => ({ pulse: 0, listen: 0, thinking: false, tool: false, waiting: false, error: false });
const pulse = (s: OrbSignal, strong = false) => void (s.pulse = Math.min(1.6, s.pulse + (strong ? 0.6 : 0.3)));
export const typed = (s: OrbSignal) => void (s.listen = Math.min(1, s.listen + 0.35));
export function token(s: OrbSignal, thinking: boolean) {
  s.thinking = thinking;
  pulse(s);
}
export const toolStarted = (s: OrbSignal, waiting: boolean) => void Object.assign(s, { tool: true, waiting });
export function toolDone(s: OrbSignal) {
  Object.assign(s, { tool: false, waiting: false });
  pulse(s, true);
}
export const failed = (s: OrbSignal) => void (s.error = true);
export const recovered = (s: OrbSignal) => void (s.error = false);
export const settle = (s: OrbSignal) => void Object.assign(s, { thinking: false, tool: false, waiting: false });

type Props = {
  signal: RefObject<OrbSignal>;
};

const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;
const darkMedia = () => window.matchMedia("(prefers-color-scheme: dark)");
const isDarkTheme = (query: MediaQueryList) => {
  const attr = document.documentElement.getAttribute("data-theme");
  return attr === "dark" ? true : attr === "light" ? false : query.matches;
};

function BasaltCore({ signal }: Props) {
  const mesh = useRef<THREE.Mesh>(null!);
  const hovered = useRef(false);
  const hover = useRef(0);
  const { gl } = useThree();
  const uniforms = useMemo(
    () => ({
      uTime: { value: 0 },
      uClock: { value: 0 },
      uListen: { value: 0 },
      uActivity: { value: 0 },
      uThinking: { value: 0 },
      uWaiting: { value: 0 },
      uAction: { value: 0 },
      uError: { value: 0 },
      uDark: { value: isDarkTheme(darkMedia()) ? 1 : 0 },
    }),
    [],
  );
  const motion = useRef({
    still: reducedMotion(),
    dark: isDarkTheme(darkMedia()) ? 1 : 0,
    dragging: false,
    lastX: 0,
    lastY: 0,
    vx: 0,
    vy: 0,
    rx: 0,
    ry: 0,
    tiltX: 0,
    tiltY: 0,
    px: 0,
    py: 0,
  });

  useEffect(() => {
    const m = motion.current;
    const el = gl.domElement;
    const down = (e: PointerEvent) => {
      m.dragging = true;
      m.lastX = e.clientX;
      m.lastY = e.clientY;
      el.setPointerCapture(e.pointerId);
      el.style.cursor = "grabbing";
    };
    const move = (e: PointerEvent) => {
      m.px = (e.clientX / window.innerWidth) * 2 - 1;
      m.py = (e.clientY / window.innerHeight) * 2 - 1;
      if (!m.dragging) return;
      m.vy = (e.clientX - m.lastX) * 0.008;
      m.vx = (e.clientY - m.lastY) * 0.008;
      m.ry += m.vy;
      m.rx += m.vx;
      m.lastX = e.clientX;
      m.lastY = e.clientY;
    };
    const up = () => {
      m.dragging = false;
      el.style.cursor = "";
    };
    const motionQuery = window.matchMedia("(prefers-reduced-motion: reduce)");
    const onMotion = () => {
      m.still = motionQuery.matches;
      if (m.still) uniforms.uDark.value = m.dark;
    };
    const darkQuery = darkMedia();
    const onTheme = () => {
      m.dark = isDarkTheme(darkQuery) ? 1 : 0;
      if (m.still) uniforms.uDark.value = m.dark;
    };
    onTheme();
    const themeObserver = new MutationObserver(onTheme);
    themeObserver.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    el.addEventListener("pointerdown", down);
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    motionQuery.addEventListener("change", onMotion);
    darkQuery.addEventListener("change", onTheme);
    return () => {
      el.removeEventListener("pointerdown", down);
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      motionQuery.removeEventListener("change", onMotion);
      darkQuery.removeEventListener("change", onTheme);
      themeObserver.disconnect();
    };
  }, [gl, uniforms]);

  useFrame((_, rawDt) => {
    const dt = Math.min(rawDt, 0.05);
    const m = motion.current;
    const ease = (k: number) => 1 - Math.exp(-dt * k);

    const sig = signal.current;
    sig.pulse *= Math.exp(-dt * 2.4);
    sig.listen *= Math.exp(-dt * 2.8);
    if (!m.still) uniforms.uClock.value += dt;
    uniforms.uListen.value += ((m.still ? 0 : Math.min(sig.listen, 1)) - uniforms.uListen.value) * ease(8);
    uniforms.uActivity.value += (Math.min(sig.pulse, 1) - uniforms.uActivity.value) * ease(6);
    uniforms.uThinking.value += ((sig.thinking ? 1 : 0) - uniforms.uThinking.value) * ease(2.5);
    const beat = m.still ? 0.8 : 0.72 + 0.28 * Math.max(Math.sin(uniforms.uClock.value * 2.6), 0) ** 3;
    uniforms.uWaiting.value += ((sig.waiting ? beat : 0) - uniforms.uWaiting.value) * ease(2.5);
    uniforms.uAction.value += ((sig.tool ? 1 : 0) - uniforms.uAction.value) * ease(3);
    uniforms.uError.value += ((sig.error ? 1 : 0) - uniforms.uError.value) * ease(3);
    if (m.still) {
      uniforms.uDark.value = m.dark;
    } else {
      const darkDelta = m.dark - uniforms.uDark.value;
      uniforms.uDark.value = Math.abs(darkDelta) < 0.001 ? m.dark : uniforms.uDark.value + darkDelta * ease(14);
    }
    const speed = 0.18 + uniforms.uActivity.value * 1.1 + uniforms.uAction.value * 0.4;
    if (!m.still) uniforms.uTime.value += dt * speed;

    if (!m.dragging) {
      m.vx *= Math.exp(-dt * 2.8);
      m.vy *= Math.exp(-dt * 2.8);
      m.rx += m.vx;
      m.ry += m.vy + (m.still ? 0 : dt * 0.05);
    }
    m.tiltX += (m.py * 0.18 - m.tiltX) * ease(3);
    m.tiltY += (m.px * 0.24 - m.tiltY) * ease(3);
    mesh.current.rotation.set(m.rx + m.tiltX, m.ry + m.tiltY, 0);

    hover.current += ((hovered.current ? 1 : 0) - hover.current) * ease(6);
    const breath = m.still ? 1 : 1 + 0.01 * Math.sin(uniforms.uClock.value * 1.15);
    mesh.current.scale.setScalar(1.0 * breath * (1 + hover.current * 0.035));
  });

  return (
    <group>
      <mesh
        ref={mesh}
        onPointerOver={() => (hovered.current = true)}
        onPointerOut={() => (hovered.current = false)}
      >
        <icosahedronGeometry args={[1, 48]} />
        <shaderMaterial vertexShader={vertexShader} fragmentShader={fragmentShader} uniforms={uniforms} />
      </mesh>
      <mesh scale={1.16} renderOrder={-1} raycast={() => null}>
        <sphereGeometry args={[1, 40, 28]} />
        <shaderMaterial
          vertexShader={haloVertex}
          fragmentShader={haloFragment}
          uniforms={uniforms}
          side={THREE.BackSide}
          transparent
          depthWrite={false}
        />
      </mesh>
    </group>
  );
}

/** Interactive sculpted basalt sphere for the empty workspace; falls back seamlessly to pure CSS without WebGL. */
export function Orb(props: Props) {
  return (
    <div className="orb-stage" aria-hidden>
      <Canvas
        className="orb"
        camera={{ position: [0, 0, 3.3], fov: 40 }}
        dpr={[1, 2]}
        gl={{ antialias: true, alpha: true }}
        fallback={<span className="hearth-orb" aria-hidden />}
      >
        <BasaltCore {...props} />
      </Canvas>
    </div>
  );
}
