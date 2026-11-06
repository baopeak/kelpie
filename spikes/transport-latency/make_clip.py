"""Generate the spike's screen-like H.264 clips with ffmpeg (libx264), no download.

1920x1080 dark "IDE" page: a sidebar, source text that scrolls, stops, then scrolls fast, a frame
counter and a moving block. 20 s each; 30 fps capped at 1.5 Mbps (Kelpie's start bitrate) and 60 fps
capped at 3 Mbps (same bytes per frame), CRF 20 under the cap with a 1 s buffer, so a still screen
costs little and the IDR is a realistic burst. One IDR at the start, no B-frames, one reference
frame, an access unit delimiter before every frame.

Usage: python make_clip.py            (writes clips/screen-30.h264 and clips/screen-60.h264)
"""

import pathlib
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[1]
FONT = "C\\:/Windows/Fonts/consola.ttf"
SECONDS = 20


def scroll_text() -> str:
    lines: list[str] = []
    for src in sorted((REPO / "crates" / "kelpied" / "src").glob("*.rs")):
        for line in src.read_text(encoding="utf-8", errors="replace").splitlines():
            lines.append(line.replace("\t", "    ")[:150])
            if len(lines) >= 400:
                return "\n".join(lines) + "\n"
    if len(lines) < 200:
        sys.exit("not enough source text found under crates/kelpied/src")
    return "\n".join(lines) + "\n"


def filter_graph(fps: int) -> str:
    # Editor text scrolls 90 px/s for 8 s, stands still for 5 s, then scrolls 300 px/s.
    # A second, offset copy in another colour gives the page syntax-highlight-like detail.
    y = "if(lt(t\\,8)\\,60-90*t\\,if(lt(t\\,13)\\,60-720\\,60-720-300*(t-13)))"
    text = "expansion=none:fontsize=18:line_spacing=5"
    return (
        f"color=c=0x1e1e1e:s=1920x1080:r={fps}:d={SECONDS},format=yuv420p,"
        f"drawtext=fontfile='{FONT}':textfile=scroll.txt:{text}:fontcolor=0xd4d4d4:x=330:y='{y}',"
        f"drawtext=fontfile='{FONT}':textfile=scroll.txt:{text}:fontcolor=0x569cd6@0.8:x=362:y='{y}+11',"
        "drawbox=x=0:y=50:w=310:h=1030:color=0x252526:t=fill,"
        f"drawtext=fontfile='{FONT}':textfile=sidebar.txt:expansion=none:fontsize=15:line_spacing=4:"
        "fontcolor=0xcccccc:x=12:y=60,"
        "drawbox=x=0:y=0:w=1920:h=50:color=0x333333:t=fill,"
        f"drawtext=fontfile='{FONT}':text='frame %{{frame_num}}':fontsize=28:fontcolor=white:x=20:y=10,"
        f"drawtext=fontfile='{FONT}':text='########':fontsize=28:fontcolor=0x4fc1ff:x='mod(t*500\\,1800)':y=10"
        "[v]"
    )


def main() -> None:
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        sys.exit("ffmpeg not found on PATH")
    out = HERE / "clips"
    out.mkdir(exist_ok=True)
    text = scroll_text()
    (out / "scroll.txt").write_text(text, encoding="utf-8")
    sidebar = [line.strip()[:34] for line in text.splitlines() if line.strip()][:60]
    (out / "sidebar.txt").write_text("\n".join(sidebar) + "\n", encoding="utf-8")
    for fps, kbps in ((30, 1500), (60, 3000)):
        graph = out / f"filter-{fps}.txt"
        graph.write_text(filter_graph(fps), encoding="utf-8")
        x264 = "keyint=100000:min-keyint=100000:scenecut=0:bframes=0:ref=1:aud=1:repeat-headers=1"
        cmd = [
            ffmpeg, "-hide_banner", "-loglevel", "error", "-y",
            "-/filter_complex", graph.name, "-map", "[v]", "-frames:v", str(fps * SECONDS),
            "-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency", "-profile:v", "high",
            "-pix_fmt", "yuv420p", "-crf", "20", "-maxrate", f"{kbps}k", "-bufsize", f"{kbps}k",
            "-x264-params", x264, "-f", "h264", f"screen-{fps}.h264",
        ]
        subprocess.run(cmd, cwd=out, check=True)
        print(f"clips/screen-{fps}.h264  {(out / f'screen-{fps}.h264').stat().st_size} bytes")


if __name__ == "__main__":
    main()
