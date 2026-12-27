#!/usr/bin/env python3
"""Send a custom GLSL shader to rsko using its DCS protocol.

Usage:
  rsko-shader.py [--id N] [--cols C] [--rows R] [--mode auto|full|shadertoy] shader.glsl
  rsko-shader.py --delete ID
  rsko-shader.py --clear

Protocol: ESC P + s <header>\\n<GLSL source> ESC \\
Header keys: cmd=set|delete|clear, id=<uint>, cols=<uint>, rows=<uint>,
             mode=auto|full|shadertoy.

Modes:
  auto (default)  Shadertoy style if the source defines mainImage() and no
                  main(); otherwise full GLSL 450 fragment shader.
  shadertoy       void mainImage(out vec4 fragColor, in vec2 fragCoord)
                  Uniforms: iResolution (vec3), iTime (float), iFrame (int).
  full            Full GLSL 450 fragment shader with its own void main()
                  and/or selection of gl_FragColor / gl_FragDepth / legacy
                  texture2D(). Default-block uniforms named u_time, time,
                  u_frame, frame, u_resolution, resolution, u_mouse etc. are
                  populated automatically; other uniforms, SSBOs, samplers,
                  textures and storage images are bound to harmless defaults.
"""
import argparse
import sys


def dcs(payload: str) -> bytes:
    return b"\x1bP+s" + payload.encode("utf-8") + b"\x1b\\"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("shader", nargs="?", help="path to GLSL file (stdin if omitted)")
    ap.add_argument("--id", type=int, default=0)
    ap.add_argument("--cols", type=int, default=40)
    ap.add_argument("--rows", type=int, default=15)
    ap.add_argument("--mode", choices=["auto", "full", "shadertoy"], default="auto")
    ap.add_argument("--delete", type=int, metavar="ID")
    ap.add_argument("--clear", action="store_true")
    args = ap.parse_args()

    if args.clear:
        out = dcs("cmd=clear\n")
    elif args.delete is not None:
        out = dcs(f"cmd=delete id={args.delete}\n")
    else:
        if args.shader:
            src = open(args.shader, encoding="utf-8").read()
        else:
            src = sys.stdin.read()
        header = f"cmd=set id={args.id} cols={args.cols} rows={args.rows}"
        if args.mode != "auto":
            header += f" mode={args.mode}"
        out = dcs(header + "\n" + src)
    sys.stdout.buffer.write(out)
    sys.stdout.buffer.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
