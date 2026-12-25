// Whether a scrolling text goes on showing its end as more comes in, or stays where the reader left it. Shared by the terminal and the chat.
// What decides is what the person did, never where the text happens to be when it changes: a finger that moved it up by a few pixels
// already means "stay", and text that grew or a keyboard that opened says nothing.

/** Closer to the end than this is the end (positions are fractions of a pixel on a zoomed or dense screen). */
const AT_END = 4;

export interface Place {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
}

export const gapBelow = (p: Place) => p.scrollHeight - p.clientHeight - p.scrollTop;

export class Follower {
  private following = true;
  /** Where the text stood when it was last put at its end, and at the last scroll. */
  private stuckAt = 0;
  private last = 0;

  /** After a scroll event: whether the text follows its end from now on. */
  scrolled(p: Place): boolean {
    const end = gapBelow(p) <= AT_END;
    if (this.following) {
      if (end) this.stuckAt = p.scrollTop;
      else if (p.scrollTop < this.stuckAt - 2) this.following = false;
    } else if (end && p.scrollTop > this.last + 0.5) {
      // Only going down to the end follows again: text put in above may leave the reader at the end without a move of theirs.
      this.following = true;
      this.stuckAt = p.scrollTop;
    }
    this.last = p.scrollTop;
    return this.following;
  }

  /** Puts the text at its end and follows it. */
  stick(el: Place) {
    el.scrollTop = el.scrollHeight;
    this.following = true;
    this.stuckAt = this.last = el.scrollTop;
  }

  /** Stays from now on, whatever the position. */
  leave(el: Place) {
    this.following = false;
    this.last = el.scrollTop;
  }

  /** Runs `change`, which puts text in above, and keeps what is read where it is. Returns how much came in. */
  keep(el: Place, change: () => void): number {
    const below = el.scrollHeight - el.scrollTop;
    const height = el.scrollHeight;
    change();
    el.scrollTop = el.scrollHeight - below;
    this.last = el.scrollTop;
    return el.scrollHeight - height;
  }
}
