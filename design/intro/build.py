"""Builds the first-run film: crates/mica-app/resources/intro/welcome.html.

film.html is the source, world.glsl draws the places, score.py writes the music (AAC in sound/).
The pictures in resources/intro/film are ours: rendered from world.glsl and photographed in the app.
"""
import base64
import json
import pathlib

here = pathlib.Path(__file__).parent
out = here.parents[1] / "crates/mica-app/resources/intro/welcome.html"


def data(kind, path):
    return f"data:{kind};base64," + base64.b64encode(path.read_bytes()).decode()


page = (here / "film.html").read_text()
sound = {n: data("audio/mp4", here / "sound" / f"{n}.m4a") for n in ("score", "tick", "go")}
for mark, value in (
    ("/*WORLD*/''", (here / "world.glsl").read_text()),
    ("/*SOUND*/{}", sound),
    ("/*WALL*/''", data("image/jpeg", here / "wall.jpg")),
):
    assert page.count(mark) == 1, mark
    page = page.replace(mark, json.dumps(value))
out.write_text(page)
