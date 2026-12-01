// The media player's registry: which extensions are video, which audio, and that nothing else is.
import { describe, expect, it } from "vitest";
import { mediaKind } from "../lib/media-kind";

describe("mediaKind", () => {
  it("knows the video and audio extensions, case-insensitively", () => {
    for (const v of ["a.mp4", "a.m4v", "a.webm", "a.mov", "a.mkv", "A.MP4"]) expect(mediaKind(v)).toBe("video");
    for (const a of ["a.mp3", "a.wav", "a.m4a", "a.aac", "a.ogg", "a.oga", "a.opus", "a.flac"]) expect(mediaKind(a)).toBe("audio");
  });
  it("leaves everything else to the other viewers", () => {
    for (const n of ["a.ts", "a.pdf", "a.png", "a.txt", "noext"]) expect(mediaKind(n)).toBeNull();
  });
});
