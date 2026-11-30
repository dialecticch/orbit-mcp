/** A round letter in place of a logo, until signed logo data exists. Decorative. */
export function LetterMark({text}:{text:string}) {
 const letter=[...text.trim()][0]?.toUpperCase()??'·';
 return <span className="v-mono" aria-hidden="true">{letter}</span>;
}
