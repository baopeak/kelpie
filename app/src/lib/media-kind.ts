// Which media the file pane plays, by extension: video in the webview's player, audio in a small card.
const VIDEO_EXT: Record<string, boolean> = { mp4: true, m4v: true, webm: true, mov: true, mkv: true };
const AUDIO_EXT: Record<string, boolean> = { mp3: true, wav: true, m4a: true, aac: true, ogg: true, oga: true, opus: true, flac: true };

export const mediaKind = (path: string): "video" | "audio" | null => {
  const e = path.split(".").pop()?.toLowerCase() ?? "";
  if (VIDEO_EXT[e]) return "video";
  if (AUDIO_EXT[e]) return "audio";
  return null;
};
