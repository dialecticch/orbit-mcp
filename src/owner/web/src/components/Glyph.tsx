import {Fragment, type ReactNode} from 'react';

// Characters the shipped fonts cannot draw. Each renders as a drawn mark;
// the character itself stays in the element for copy, search and screen readers.
const NAMES = {'→': 'right', '↗': 'up-right', '↑': 'up', '↓': 'down', '≈': 'approx'} as const;
export type GlyphChar = keyof typeof NAMES;
const SPLIT = /([→↗↑↓≈])/;

export function Glyph({c}: {c: GlyphChar}) {
  return <span className="drawn-glyph" data-glyph={NAMES[c]}>{c}</span>;
}

export function withGlyphs(text: string): ReactNode {
  if (!SPLIT.test(text)) return text;
  return text.split(SPLIT).map((part, i) =>
    part in NAMES ? <Glyph key={i} c={part as GlyphChar}/> : <Fragment key={i}>{part}</Fragment>,
  );
}
