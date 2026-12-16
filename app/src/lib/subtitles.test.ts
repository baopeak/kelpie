import { describe, expect, it } from "vitest";
import { parseSubtitles, srtToVtt } from "./subtitles";

describe("subtitles parser", () => {
  it("parses SRT cues and converts SRT to WebVTT", () => {
    const srt = `1\n00:00:01,500 --> 00:00:04,200\nWelcome to <i>Hedingham</i> Castle.\n\n2\n00:00:05,000 --> 00:00:08,000\nNotice there is no chimney.\n`;
    const cues = parseSubtitles(srt, "srt");
    expect(cues).toHaveLength(2);
    expect(cues[0].text).toBe("Welcome to Hedingham Castle.");
    expect(cues[0].startSec).toBeCloseTo(1.5, 2);
    const vtt = srtToVtt(srt);
    expect(vtt.startsWith("WEBVTT\n\n")).toBe(true);
    expect(vtt).toContain("00:00:01.500 --> 00:00:04.200");
  });

  it("parses ASS dialogue lines stripping override tags", () => {
    const ass = `[Events]\nDialogue: 0,0:00:02.00,0:00:05.50,Default,,0,0,0,,{\\an8}Hello\\NWorld`;
    const cues = parseSubtitles(ass, "ass");
    expect(cues).toHaveLength(1);
    expect(cues[0].text).toBe("Hello\nWorld");
    expect(cues[0].endSec).toBeCloseTo(5.5, 2);
  });
});
