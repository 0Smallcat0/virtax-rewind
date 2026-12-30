#!/usr/bin/env python3
"""Draws the film from its recordings: render.py OUT.mp4 [--sheet SHEET.png]
[--scene NAME ...] [--at SECONDS PICTURE.png]

film/scenes.py says what is shown. A pane is a recording played through a
terminal emulator, so nothing in it is drawn by hand; titles, captions and
clocks stand outside of the panes."""
import argparse
import bisect
import glob
import json
import os
import subprocess
import sys

import pyte
from PIL import Image, ImageDraw, ImageFont

WIDTH, HEIGHT, FPS = 1920, 1080, 30
MARGIN, GAP = 40, 34
TITLE_Y, HEAD_Y, PANE_Y, PANE_H, CAPTION_Y = 28, 108, 156, 704, 888
BACK, PANE, TEXT, DIM, ACCENT, WARN = (
    "#0d1117", "#161b22", "#e6edf3", "#9aa7b4", "#7ee787", "#ffa657")
COLORS = {
    "default": TEXT, "black": "#484f58", "red": "#ff7b72", "green": ACCENT,
    "brown": WARN, "blue": "#79c0ff", "magenta": "#d2a8ff",
    "cyan": "#a5d6ff", "white": TEXT,
}
HERE = os.path.dirname(os.path.abspath(__file__))


def font_file(name):
    for place in ("/usr/share/fonts/truetype/dejavu", os.environ.get("FILM_FONTS", "")):
        path = os.path.join(place, name)
        if os.path.exists(path):
            return path
    sys.exit(f"no {name}: install fonts-dejavu-core or set FILM_FONTS")


FONTS = {}


def font(size, name="DejaVuSans.ttf"):
    if (size, name) not in FONTS:
        FONTS[size, name] = ImageFont.truetype(font_file(name), size)
    return FONTS[size, name]


class Cast:
    """A recording, and the terminal it is played on. Time only goes on."""

    def __init__(self, name, width):
        # A take of its own, or made out of a run's files by replay.py.
        paths = [os.path.join(HERE, of, name + ".cast") for of in ("made", "casts")]
        with open(next(path for path in paths if os.path.exists(path)), encoding="utf-8") as file:
            head = json.loads(file.readline())
            self.events = [json.loads(line) for line in file]
        self.screen = pyte.Screen(head["width"], head["height"])
        self.stream = pyte.Stream(self.screen)
        self.next = 0
        self.width = width
        size = 60
        while font(size, "DejaVuSansMono.ttf").getlength("M") * head["width"] > width - 16:
            size -= 1
        self.font = font(size, "DejaVuSansMono.ttf")
        self.cell = self.font.getlength("M")
        self.line = min(PANE_H / head["height"], size * 1.3)
        self.image = None

    def at(self, time):
        fed = self.next
        while self.next < len(self.events) and self.events[self.next][0] <= time:
            self.stream.feed(self.events[self.next][2])
            self.next += 1
        if self.image is None or fed != self.next:
            self.draw()
        return self.image

    def draw(self):
        self.image = Image.new("RGB", (self.width, PANE_H), PANE)
        draw = ImageDraw.Draw(self.image)
        for y in range(self.screen.lines):
            row = self.screen.buffer[y]
            for x in range(self.screen.columns):
                char = row[x]
                if char.data.strip():
                    draw.text((8 + x * self.cell, y * self.line), char.data,
                              COLORS.get(char.fg, TEXT), self.font)
        x, y = 8 + self.screen.cursor.x * self.cell, self.screen.cursor.y * self.line
        if not self.screen.cursor.hidden:
            draw.rectangle((x, y + self.line - 5, x + self.cell, y + self.line - 2), DIM)


class Way:
    """Film time to the time of a recording: parts [from, to, speed]."""

    def __init__(self, parts):
        self.parts, self.starts, self.seconds = parts, [], 0.0
        for begin, end, speed in parts:
            assert end >= begin, parts
            self.starts.append(self.seconds)
            # Speed 0 holds the picture for `end - begin` seconds.
            self.seconds += (end - begin) / (speed or 1)

    def at(self, time):
        i = bisect.bisect_right(self.starts, time) - 1
        begin, end, speed = self.parts[i]
        return min(end, begin + (time - self.starts[i]) * speed), speed


def wrapped(draw, text, fnt, width):
    lines = []
    for part in text.split("\n"):
        line = ""
        for word in part.split(" "):
            longer = f"{line} {word}" if line else word
            if line and draw.textlength(longer, fnt) > width:
                lines.append(line)
                longer = word
            line = longer
        lines.append(line)
    return lines


def clock(seconds):
    return f"{int(seconds // 60)}:{seconds % 60:04.1f}"


class Scene:
    def __init__(self, scene):
        self.scene = scene
        panes = scene.get("panes", [])
        count = max(1, len(panes))
        width = (WIDTH - 2 * MARGIN - GAP * (count - 1)) // count
        self.panes = []
        for i, pane in enumerate(panes):
            way = Way(pane["way"])
            self.panes.append((MARGIN + i * (width + GAP), width, pane, way, Cast(pane["cast"], width)))
        self.seconds = scene.get("seconds") or max(way.seconds for _, _, _, way, _ in self.panes)
        self.last = None, None

    def caption(self, time):
        said = ""
        for at, text in self.scene.get("captions", []):
            if at <= time:
                said = text
        return said

    def frame(self, time):
        heads, images = [], []
        for x, width, pane, way, cast in self.panes:
            at, speed = way.at(min(time, way.seconds))
            images.append(cast.at(at))
            head = "" if speed in (0, 1) else f"{speed:g}x speed"
            if pane.get("clock") is not None:
                head = f"{head}  {clock(max(0, at - pane['clock']))}".strip()
            heads.append(head)
        key = self.caption(time), tuple(heads), tuple(id(image) for image in images)
        if key == self.last[0]:
            return self.last[1]
        picture = Image.new("RGB", (WIDTH, HEIGHT), BACK)
        draw = ImageDraw.Draw(picture)
        draw.text((MARGIN, TITLE_Y), self.scene.get("title", ""), TEXT, font(46, "DejaVuSans-Bold.ttf"))
        room = WIDTH - 2 * MARGIN - 30 - draw.textlength(self.scene.get("run", ""), font(30))
        assert draw.textlength(self.scene.get("title", ""), font(46, "DejaVuSans-Bold.ttf")) < room, "the title is too long"
        draw.text((WIDTH - MARGIN - 4, TITLE_Y + 12), self.scene.get("run", ""), DIM, font(30), anchor="ra")
        for (x, width, pane, _, _), head, image in zip(self.panes, heads, images):
            draw.text((x + 4, HEAD_Y), pane["name"], ACCENT, font(32))
            room = width - 24 - draw.textlength(head, font(32, "DejaVuSansMono.ttf"))
            assert draw.textlength(pane["name"], font(32)) < room, f"too long: {pane['name']}"
            if head:
                draw.text((x + width - 4, HEAD_Y), head, WARN, font(32, "DejaVuSansMono.ttf"), anchor="ra")
            picture.paste(image, (x, PANE_Y))
        y = 150
        for size, color, text in self.scene.get("card", []):
            for line in wrapped(draw, text, font(size), WIDTH - 2 * 120):
                draw.text((120, y), line, {"text": TEXT, "dim": DIM, "accent": ACCENT}[color], font(size))
                y += int(size * 1.45)
            y += 22
        assert y < CAPTION_Y or not self.scene.get("card"), "the card is too long"
        lines = wrapped(draw, key[0], font(42), WIDTH - 2 * MARGIN)
        assert len(lines) <= 3, f"too long: {key[0]}"
        for i, line in enumerate(lines):
            draw.text((MARGIN, CAPTION_Y + i * 58), line, TEXT, font(42))
        self.last = key, picture
        return picture


def main():
    ask = argparse.ArgumentParser()
    ask.add_argument("out")
    ask.add_argument("--sheet", help="also one picture every 3 s, as sheets SHEET-N.png")
    ask.add_argument("--scene", action="append")
    ask.add_argument("--stills", action="store_true", help="no film, only the sheets")
    ask.add_argument("--every", type=float, default=3, help="seconds from one picture of the sheets to the next")
    ask = ask.parse_args()
    sys.path.insert(0, HERE)
    import scenes
    chosen = [s for s in scenes.FILM if not ask.scene or s.__name__ in ask.scene]
    film = None
    if not ask.stills:
        film = subprocess.Popen(
            ["ffmpeg", "-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24",
             "-s", f"{WIDTH}x{HEIGHT}", "-r", str(FPS), "-i", "-", "-c:v", "libx264",
             "-preset", "slow", "-crf", "18", "-tune", "animation", "-pix_fmt", "yuv420p",
             "-movflags", "+faststart", ask.out], stdin=subprocess.PIPE)
    frames, stills, step = 0, [], round(ask.every * FPS)
    for scene in chosen:
        drawn = Scene(scene())
        count = round(drawn.seconds * FPS)
        print(f"{clock(frames / FPS)}  {scene.__name__}  {drawn.seconds:.1f} s", flush=True)
        for i in range(count):
            if film or frames % (step) == 0:
                picture = drawn.frame(i / FPS)
            if film:
                film.stdin.write(picture.tobytes())
            if frames % (step) == 0:
                stills.append((frames / FPS, picture))
            frames += 1
    print(f"{clock(frames / FPS)}  end")
    with open(os.path.splitext(ask.out)[0] + "-numbers.txt", "w", encoding="utf-8") as file:
        file.write(scenes.figures.table())
    if film:
        film.stdin.close()
        if film.wait():
            sys.exit("ffmpeg failed")
    if frames > 180 * FPS:
        sys.exit("longer than 3 minutes")
    if ask.sheet:
        for old in glob.glob(f"{ask.sheet}-*.png"):
            os.remove(old)
        for n in range(0, len(stills), 6):
            sheet = Image.new("RGB", (2 * 970, 3 * 580), "#30363d")
            for i, (at, picture) in enumerate(stills[n : n + 6]):
                x, y = i % 2 * 970 + 5, i // 2 * 580 + 34
                sheet.paste(picture.resize((960, 540), Image.LANCZOS), (x, y))
                ImageDraw.Draw(sheet).text((x, y - 32), clock(at), TEXT, font(26))
            sheet.save(f"{ask.sheet}-{n // 6 + 1:02}.png")


main()
