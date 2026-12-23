import type { RequestResponse } from "../../../web/src/proto/RequestResponse.ts";

export type Kind =
  "echo" | "steps" | "question" | "approve" | "wait" | "agent" | "tool";

export type Message = {
  id: string;
  mark: string;
  text: string;
  kind: Kind;
  thread: string;
  step: string;
  app: string;
  queue: boolean;
  sentAt: number;
  answeredAt: number | null;
  accepted: "yes" | "no" | "unknown";
  queued: boolean;
  moved: boolean;
  refusal?: string;
};

export type Reason = {
  thread: string;
  why: string;
  from: number;
  until: number;
};

export type Child = {
  mark: string;
  parent: string;
  step: string;
};

export type Reminder = {
  mark: string;
  thread: string;
  step: string;
};

export type Answer = {
  request: string;
  thread: string;
  label: string;
  response: RequestResponse;
};

const FILLER =
  "the quick brown fox jumps over a lazy dog while seven small boats drift past the old harbour wall ".replace(
    "quick ",
    "",
  );

export class Ledger {
  readonly messages: Message[] = [];
  readonly reasons: Reason[] = [];
  readonly returned: { thread: string; text: string }[] = [];
  readonly children: Child[] = [];
  readonly reminders: Reminder[] = [];
  readonly answers: Answer[] = [];
  readonly deleted = new Set<string>();
  readonly tally = new Map<string, number>();
  private n = 0;

  mark(step: string): string {
    return `z${step.replace(/\W/g, "x")}n${this.n++}z`;
  }

  count(what: string) {
    this.tally.set(what, (this.tally.get(what) ?? 0) + 1);
  }

  text(kind: Kind, mark: string, words = 0): string {
    switch (kind) {
      case "echo": {
        const filler = FILLER.repeat(Math.ceil(words / 18)).trim();
        return words ? `echo ${mark} ${filler} ${mark}` : `echo ${mark} done`;
      }
      case "steps":
        return `look into ${mark} please`;
      case "tool":
        return mark;
      case "question":
      case "approve":
      case "wait":
      case "agent":
        return `${kind} ${mark}`;
    }
  }

  begin(
    m: Omit<Message, "answeredAt" | "accepted" | "queued" | "moved" | "sentAt">,
  ): Message {
    const full: Message = {
      ...m,
      sentAt: Date.now(),
      answeredAt: null,
      accepted: "unknown",
      queued: false,
      moved: false,
    };
    this.messages.push(full);
    return full;
  }

  excuse(thread: string, why: string): Reason {
    const r = { thread, why, from: Date.now(), until: Infinity };
    this.reasons.push(r);
    return r;
  }

  endExcuses() {
    for (const r of this.reasons) r.until = Math.min(r.until, Date.now());
  }

  excused(m: Message): string | null {
    const r = this.reasons.find(
      (x) => x.thread === m.thread && x.until >= m.sentAt,
    );
    return r?.why ?? null;
  }

  wasReturned(m: Message): boolean {
    return this.returned.some(
      (r) => r.thread === m.thread && r.text.includes(m.mark),
    );
  }

  forget(threads: Set<string>) {
    const keep = <T extends { thread: string }>(list: T[]) => {
      const left = list.filter((x) => !threads.has(x.thread));
      list.splice(0, list.length, ...left);
    };
    keep(this.messages);
    keep(this.reasons);
    keep(this.returned);
    keep(this.reminders);
    keep(this.answers);
  }
}
