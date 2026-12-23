export const KEYWORDS = [
  {
    word: "echo TEXT",
    match: /^\s*echo\s([\s\S]*)$/i,
    does: "answers with TEXT",
  },
  {
    word: "mcp TOOL JSON",
    match: /^\s*mcp\s+(\S+)\s*([\s\S]*)$/i,
    does: "calls a corra tool, like mcp threads_list {}",
  },
  {
    word: "sh COMMAND",
    match: /^\s*sh\s+([\s\S]*)$/i,
    does: "runs COMMAND in a shell with the session's environment",
  },
  {
    word: "/compact",
    match: /^\s*\/compact\s*$/i,
    does: "compacts the conversation",
  },
  { word: "quick", match: /\bquick\b/i, does: "answers in one line" },
  { word: "question", match: /\bquestions?\b/i, does: "asks two questions" },
  {
    word: "approve",
    match: /\bapprov(e|al)\b/i,
    does: "asks before writing a file",
  },
  {
    word: "wait",
    match: /\bwait\b/i,
    does: "starts a command in the background",
  },
  { word: "agent", match: /\bagents?\b/i, does: "starts a background agent" },
] as const;

export type Keyword = (typeof KEYWORDS)[number]["word"];

export function keywordIn(
  text: string,
): { word: Keyword; parts: string[] } | null {
  for (const k of KEYWORDS) {
    const m = k.match.exec(text);
    if (m) return { word: k.word, parts: m.slice(1) };
  }
  return null;
}

export const ANYTHING_ELSE = "anything else gets an 8-step turn";

export const keywordList = () => KEYWORDS.map((k) => k.word).join(", ");
