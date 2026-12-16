import { describe, expect, it } from "vitest";
import { filterAudioQueue, formatAudioTime, nextTrackPath, parentFolderOf } from "./audio-player";

describe("audio-player helpers", () => {
  it("formats short and hour-long timestamps", () => {
    expect(formatAudioTime(0)).toBe("0:00");
    expect(formatAudioTime(65)).toBe("1:05");
    expect(formatAudioTime(3661)).toBe("1:01:01");
    expect(formatAudioTime(Number.NaN)).toBe("0:00");
  });

  it("extracts parent folder and filters sibling audio files", () => {
    expect(parentFolderOf("content/items/a/output/ep1.mp3")).toBe("content/items/a/output");
    expect(parentFolderOf("track.mp3")).toBe("");
    const q = filterAudioQueue([
      { name: "ep1.mp3", path: "out/ep1.mp3", is_dir: false },
      { name: "clip.mp4", path: "out/clip.mp4", is_dir: false },
      { name: "ep2.wav", path: "out/ep2.wav", is_dir: false },
      { name: "sub", path: "out/sub", is_dir: true },
    ]);
    expect(q).toEqual(["out/ep1.mp3", "out/ep2.wav"]);
  });

  it("cycles prev/next cleanly across queue wrap-around", () => {
    const q = ["out/a.mp3", "out/b.mp3", "out/c.mp3"];
    expect(nextTrackPath(q, "out/a.mp3", 1)).toBe("out/b.mp3");
    expect(nextTrackPath(q, "out/c.mp3", 1)).toBe("out/a.mp3");
    expect(nextTrackPath(q, "out/a.mp3", -1)).toBe("out/c.mp3");
    expect(nextTrackPath(["only.mp3"], "only.mp3", 1)).toBeNull();
  });
});
