#!/usr/bin/env python3
"""Draws the Saihai mark from its geometry and prints it as SVG.

Seven blades stand on rays from one point O, 180/8 = 22.5 degrees apart. Every
length is a multiple of U, a 24th of the longest blade.

  axis      a(k) = 157.5 - 22.5 k degrees                  k = 0..6
  length    R(k) = 24 U * 2 ** ((k - 6) / 16)              doubles in a full turn
  width     3/5 of the 22.5-degree step; the gaps take the other 2/5
  root      a circle of U/4 on the ring of 3 U around O; the edges are its tangents
  end       off square by t(k) = 22.5 (1 - (6 - k)^2 / 24) degrees
  underside of the first and last blade: an arc of radius 48 U
  grip      a quarter circle of radius 8 U, its center on the last blade's edge

    logo.py [--color CSS] [--guides] [--size N] [--margin N]
"""
import argparse
import cmath
import math

U = 10.0
STEP = 22.5
HALF = STEP * 3 / 5 / 2
RING, ROOT, SWEEP, GRIP = 3 * U, U / 4, 48 * U, 8 * U


def ray(degrees, length=1.0):
    return cmath.rect(length, math.radians(degrees))


def dot(a, b):
    return (a.conjugate() * b).real


def axis(k):
    return 157.5 - STEP * k


def length(k):
    return 24 * U * 2 ** ((k - 6) / 16)


def tilt(k):
    return STEP * (1 - (6 - k) ** 2 / 24)


def corner(k, side):
    """Where the end cut meets the blade's left (+1) or right (-1) edge."""
    normal = ray(axis(k) + tilt(k))
    edge = ray(axis(k) + side * HALF)
    return edge * dot(normal, ray(axis(k), length(k))) / dot(normal, edge)


def tangent(point, center, radius, side):
    """Where the line from `point` touches the circle, on the given side."""
    away = point - center
    turn = math.acos(radius / abs(away))
    return center + away / abs(away) * cmath.rect(radius, side * turn)


def meet(a, ra, b, rb, side):
    """One of the two points where two circles cross."""
    d = abs(b - a)
    x = (d * d + ra * ra - rb * rb) / (2 * d)
    return a + (b - a) / d * complex(x, side * math.sqrt(ra * ra - x * x))


def shapes():
    """Each shape: a start point, then ('L', to) or ('A', radius, sweep, to).

    Points have y up; sweep 1 is clockwise on screen, as in SVG.
    """
    out, circles = [], []
    for k in range(6):
        root = ray(axis(k), RING)
        left, right = corner(k, 1), corner(k, -1)
        end = tangent(right, root, ROOT, -1)
        if k == 0:
            low = meet(left, SWEEP, root, SWEEP + ROOT, 1)
            if low.imag > 0:
                low = meet(left, SWEEP, root, SWEEP + ROOT, -1)
            start = root + (low - root) / abs(low - root) * ROOT
            circles.append((low, SWEEP))
            first = ("A", SWEEP, 0, left)
        else:
            start = tangent(left, root, ROOT, 1)
            first = ("L", left)
        out.append((start, [first, ("L", right), ("L", end), ("A", ROOT, 1, start)]))
    # The last blade: the same edge, carried on past its root into the grip.
    left, right = corner(6, 1), corner(6, -1)
    touch = tangent(left, ray(axis(6), RING), ROOT, 1)
    along = (left - touch) / abs(left - touch)
    center = touch + along * (dot(along, -touch) + GRIP / 2)
    butt = center - along * GRIP
    heel = center - 1j * along * GRIP
    notch = heel + ray(axis(1), GRIP / 2)
    low = meet(right, SWEEP, notch, SWEEP, 1)
    if low.imag > 0:
        low = meet(right, SWEEP, notch, SWEEP, -1)
    circles += [(low, SWEEP), (center, GRIP)]
    out.append((butt, [("L", left), ("L", right), ("A", SWEEP, 0, notch),
                       ("L", heel), ("A", GRIP, 1, butt)]))
    return out, circles


def bounds(shape_list):
    points = []
    for start, segments in shape_list:
        points.append(start)
        points += [s[-1] for s in segments]
    # The grip's lowest point lies inside its arc.
    center = shapes()[1][-1][0]
    points.append(center - 1j * GRIP)
    xs, ys = [p.real for p in points], [p.imag for p in points]
    return min(xs), min(ys), max(xs), max(ys)


def n(value):
    text = f"{value:.3f}".rstrip("0").rstrip(".")
    return "0" if text == "-0" else text


def draw(place, scale):
    out = []
    for start, segments in shapes()[0]:
        xy = lambda p: "{} {}".format(*map(n, place(p)))
        d = "M" + xy(start)
        for s in segments:
            d += "L" + xy(s[1]) if s[0] == "L" else \
                f"A{n(s[1] * scale)} {n(s[1] * scale)} 0 0 {s[2]} {xy(s[3])}"
        out.append(d + "Z")
    return out


def guides(place, scale, ink="#e0483e"):
    def line(a, b):
        (x, y), (z, w) = place(a), place(b)
        return f'<path d="M{n(x)} {n(y)}L{n(z)} {n(w)}"/>'

    def circle(c, r):
        x, y = place(c)
        return f'<circle cx="{n(x)}" cy="{n(y)}" r="{n(r * scale)}"/>'

    out = [line(0, ray(axis(k), 27 * U)) for k in range(7)]
    out.append(circle(0, RING))
    out += [circle(*c) for c in shapes()[1]]
    spiral = [place(ray(axis(k / 8), length(k / 8))) for k in range(-4, 53)]
    out.append('<path d="M' + "L".join(f"{n(x)} {n(y)}" for x, y in spiral) + '"/>')
    return f'<g fill="none" stroke="{ink}" stroke-width="1.2">{"".join(out)}</g>'


def main():
    ask = argparse.ArgumentParser(description="Draw the Saihai mark as SVG.")
    ask.add_argument("--color", default="#1c1b1d")
    ask.add_argument("--guides", action="store_true", help="show the construction")
    ask.add_argument("--size", type=float, default=1024)
    ask.add_argument("--margin", type=float, help="an eighth of the size unless given")
    args = ask.parse_args()
    if args.margin is None:
        args.margin = args.size / 8
    if not 0 <= args.margin < args.size / 2:
        ask.error("the margin must be at least 0 and less than half the size")
    x0, y0, x1, y1 = bounds(shapes()[0])
    scale = (args.size - 2 * args.margin) / (x1 - x0)
    mx, my, half = (x0 + x1) / 2, (y0 + y1) / 2, args.size / 2

    def place(p):
        return half + (p.real - mx) * scale, half - (p.imag - my) * scale

    print(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {n(args.size)} {n(args.size)}">')
    print("<!-- Saihai (采配), the commander's baton. Drawn by assets/logo/logo.py. -->")
    print(f'<path fill="{args.color}" d="{"".join(draw(place, scale))}"/>')
    if args.guides:
        print(guides(place, scale))
    print("</svg>")


if __name__ == "__main__":
    main()
