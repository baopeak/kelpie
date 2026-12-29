import { describe, expect, it } from "vitest";
import { joinStyled, parseTerminalScreen, reuseBlocks, sliceStyled, trimStartStyled, type StyledLine } from "./term-blocks";
import type { Run } from "./screen-sync";

describe("styled line slicing and joining", () => {
  it("preserves UTF-16 ANSI run boundaries across trimStart and join", () => {
    const line: StyledLine = {
      text: "    Tiếp tục",
      runs: [[4, -1, -1, 0], [4, 2, -1, 1], [4, -1, 8, 0]],
    };
    const trimmed = trimStartStyled(line);
    expect(trimmed.text).toBe("Tiếp tục");
    expect(trimmed.runs).toEqual([[4, 2, -1, 1], [4, -1, 8, 0]]);

    const joined = joinStyled([trimmed, { text: "công việc", runs: [[9, 4, -1, 0]] }], " ");
    expect(joined.text).toBe("Tiếp tục công việc");
    expect(joined.runs).toEqual([[4, 2, -1, 1], [4, -1, 8, 0], [1, -1, -1, 0], [9, 4, -1, 0]]);
  });

  it("handles emoji surrogate pairs cleanly when slicing", () => {
    const line: StyledLine = { text: "  🙂 ok", runs: [[2, -1, -1, 0], [2, 2, -1, 0], [3, -1, -1, 0]] };
    const s = sliceStyled(line, 2, 4);
    expect(s.text).toBe("🙂");
    expect(s.runs).toEqual([[2, 2, -1, 0]]);
  });
});

describe("blocks of the next screen", () => {
  it("keep the object of an unchanged block, also one that moved, so that only what changed is drawn again", () => {
    const rows = (last: string) => ["❯ first question", "", "⏺ First answer", "", "❯ first question", "", `⏺ ${last}`];
    const prev = parseTerminalScreen(rows("a"), []).blocks;
    const next = parseTerminalScreen(["new line above", "", ...rows("b")], []).blocks;
    const kept = reuseBlocks(prev, next);
    expect(kept).toEqual(next);
    const shared = kept.filter((b) => prev.includes(b));
    expect(shared.length).toBeGreaterThanOrEqual(3);
    expect(new Set(kept).size, "no block twice").toBe(kept.length);
  });
});

describe("parseTerminalScreen on real Coding CLI layouts", () => {
  it("segments Devin TUI (screenshot 1): tools, todo list, thinking activity, right-aligned user pill, hides placeholder and compacts footer", () => {
    const rows = [
      "✓ Patched .\\plans\\reports\\261214-cc0-channel-sound.md +79",
      "✓ python -B -X utf8 - <<'PY' (+7 lines)",
      "✓ Read shell 277ec2",
      "",
      "● Updated todo list (5 items)",
      "  │ ✓ 1. Mở profile Patchright và kiểm tra yêu cầu đăng nhập",
      "  │ ✓ 2. Tải, kiểm tra và phân loại nhạc",
      "  └ ● 5. Làm mẫu âm thanh Malbork",
      "",
      ": Thinking · 31m 55s (esc twice to interrupt)",
      "────────────────────────────────────────",
      "                              Tiếp tục",
      "công việc còn đang dở trong ph… ──",
      "› Guide Devin while it works",
      "────────────────────────────────────────",
      "GPT-6.3 Astra High Thinking · bypass · 6 subagents · 1 shell ↓",
      "ctrl+o to expand edits",
    ];
    const styles: (Run[] | null)[] = rows.map((r) =>
      r.includes("Tiếp tục") ? [[30, -1, -1, 0], [8, 15, 8, 0]] : null,
    );

    const parsed = parseTerminalScreen(rows, styles, { kind: "devin" });
    expect(parsed.hints).toEqual(["esc2", "ctrl-o"]);
    expect(parsed.tuiDraft).toBeNull();
    expect(parsed.activity).toEqual({ text: "Thinking · 31m 55s (esc twice to interrupt)", interruptHint: "esc2" });
    expect(parsed.footer?.summary).toContain("GPT-6.3 Astra High Thinking");
    expect(parsed.footer?.summary).toContain("6 subagents");
    expect(parsed.footer?.summary).toContain("bypass");

    const userBlocks = parsed.blocks.filter((b) => b.kind === "user");
    expect(userBlocks).toHaveLength(1);
    expect(userBlocks[0].kind === "user" && userBlocks[0].lines[0].text).toBe("Tiếp tục công việc còn đang dở trong ph…");
    expect(userBlocks[0].kind === "user" && userBlocks[0].source).toBe("right_pill");

    const tools = parsed.blocks.filter((b) => b.kind === "tool");
    expect(tools.length).toBeGreaterThanOrEqual(4);
    expect(parsed.blocks.some((b) => b.kind === "prose" && b.paragraphs.some((p) => p.text.includes("Thinking")))).toBe(false);
  });

  it("segments Claude Code TUI (screenshot 2): reflows Vietnamese prose, preserves ASCII tables, extracts unsent TUI draft with images, compacts 7-line footer", () => {
    const rows = [
      "Mã cảnh nằm ở studio/films/castle-pilot/ (keep.js, render.mjs). Lúc render ảnh tĩnh mình không giữ khoá",
      "  render; nếu khi bắt đầu đã có khoá khác thì render.mjs tự dừng. Tiếp theo mình sửa ba điểm hình ảnh trên",
      "  cho khung A, rồi chuyển sang bản thử cây cầu (C2).",
      "",
      "┌──────────────┬────────┬────────┬────────┐",
      "│ Model        │ Bản    │ Điểm A │ Điểm B │",
      "├──────────────┼────────┼────────┼────────┤",
      "│ gpt-6.2-sol  │ v4     │ 6      │ 7      │",
      "└──────────────┴────────┴────────┴────────┘",
      "",
      "* Brewed for 46m 1s · done 19:47",
      "────────────────────────────────────────",
      "› Lên mạng nghiên cứu kĩ xem các video trong dự án nên chèn nhạc vô cho hay hơn",
      "  không[Image #8] [Image #9] [Image #10]",
      "────────────────────────────────────────",
      "  ✦ Opus 5.5  ●●○○○ medium  ▤ D:\\Works\\ai-affiliate",
      "  ◔ ctx ━━━─── 32% of 1000k  ┆  5h 2%  ┆  +2710 -159",
      "  ▸▸ bypass permissions on (shift+tab to cycle)",
    ];
    const parsed = parseTerminalScreen(rows, [], { kind: "claude" });

    expect(parsed.hints).toEqual(["shift-tab"]);
    expect(parsed.tuiDraft).toEqual({
      text: "Lên mạng nghiên cứu kĩ xem các video trong dự án nên chèn nhạc vô cho hay hơn không[Image #8] [Image #9] [Image #10]",
      hasImages: true,
    });
    expect(parsed.footer?.summary).toBe("Opus 5.5 · ctx 32% of 1000k · +2710 -159 · bypass");
    expect(parsed.footer?.rawLines).toHaveLength(3);

    const prose = parsed.blocks.find((b) => b.kind === "prose");
    expect(prose?.kind).toBe("prose");
    if (prose?.kind === "prose") {
      expect(prose.paragraphs).toHaveLength(1);
      expect(prose.paragraphs[0].text).toContain("cho khung A, rồi chuyển sang bản thử cây cầu (C2).");
    }

    const table = parsed.blocks.find((b) => b.kind === "table");
    expect(table?.kind === "table" && table.lines).toHaveLength(5);

    const meta = parsed.blocks.find((b) => b.kind === "meta");
    expect(meta?.kind === "meta" && meta.line.text).toBe("* Brewed for 46m 1s · done 19:47");
  });

  it("never hides bottom lines when a live prompt menu is active", () => {
    const rows = [
      "Allow Bash(rm -rf tmp)?",
      "❯ 1. Yes",
      "  2. No",
      "Esc to cancel",
    ];
    const parsed = parseTerminalScreen(rows, [], { kind: "claude", hasPrompt: true });
    expect(parsed.footer).toBeNull();
    expect(parsed.tuiDraft).toBeNull();
    expect(parsed.blocks.length).toBeGreaterThan(0);
  });

  it("says the agent's mode, and that its view was scrolled up on the computer", () => {
    const at = (...tail: string[]) => parseTerminalScreen(["● Done", ...tail], [], { kind: "claude" });
    expect(at("  ⏵⏵ bypass permissions on (shift+tab to cycle)").mode).toBe("bypass");
    expect(at("  ⏵⏵ accept edits on (shift+tab to cycle)").mode).toBe("edits");
    expect(at("  ⏸ plan mode on (shift+tab to cycle)").mode).toBe("plan");
    expect(at("  ? for shortcuts").mode).toBeNull();
    expect(at("  2 new messages (ctrl+end) ↓").hints).toContain("ctrl-end");
  });
});
