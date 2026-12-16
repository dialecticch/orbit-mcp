// Line icons: 20px grid, stroke only, in the current text colour.
const paths={
 layers:'<path d="m10 3 7 3.5-7 3.5-7-3.5zM3 10l7 3.5 7-3.5M3 13.5 10 17l7-3.5"/>',
 out:'<path d="M8 4H5.5A1.5 1.5 0 0 0 4 5.5v9A1.5 1.5 0 0 0 5.5 16h9a1.5 1.5 0 0 0 1.5-1.5V12M11.5 4H16v4.5M16 4l-7 7"/>',
 plus:'<path d="M10 4v12M4 10h12"/>',
 overview:'<path d="M3 3h6v8H3zM11 3h6v5h-6zM11 10h6v7h-6zM3 13h6v4H3z"/>',
 activity:'<path d="M3 5h14M3 10h14M3 15h9"/>',
 portfolio:'<circle cx="10" cy="10" r="7"/><path d="M10 3v7h7"/>',
 packages:'<path d="m10 2.5 7 3.5v8l-7 3.5L3 14V6zM3 6l7 3.5L17 6M10 9.5v8"/>',
 rules:'<path d="M10 2.5 4 5v5c0 3.6 2.6 6.4 6 7.5 3.4-1.1 6-3.9 6-7.5V5z"/>',
 billing:'<rect x="2.5" y="4.5" width="15" height="11" rx="2"/><path d="M2.5 8.5h15"/>',
 settings:'<circle cx="10" cy="10" r="2.5"/><path d="M10 2v2.5M10 15.5V18M2 10h2.5M15.5 10H18M4.3 4.3l1.8 1.8M13.9 13.9l1.8 1.8M4.3 15.7l1.8-1.8M13.9 6.1l1.8-1.8"/>',
 bell:'<path d="M5 8a5 5 0 0 1 10 0c0 5 2 6 2 6H3s2-1 2-6M8.5 17a1.6 1.6 0 0 0 3 0"/>',
 chev:'<path d="m5 8 5 5 5-5"/>',
 close:'<path d="m5 5 10 10M15 5 5 15"/>',
 copy:'<rect x="7" y="7" width="10" height="10" rx="2"/><path d="M13 7V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2h2"/>',
 ext:'<path d="M8 4H4v12h12v-4M11 3h6v6M17 3l-8 8"/>',
 back:'<path d="M12 5 7 10l5 5"/>',
 check:'<path d="m4.5 10.5 3.5 3.5 7.5-8"/>',
 menu:'<path d="M3 5h14M3 10h14M3 15h14"/>',
} as const;
export type IconName=keyof typeof paths;
export const ICON_NAMES=Object.keys(paths) as IconName[];
/** Decorative: always aria-hidden. Name the control that holds it instead. */
export function Icon({name,className='v-icon'}:{name:IconName;className?:string}) {
 return <svg className={className} viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false" dangerouslySetInnerHTML={{__html:paths[name]}}/>;
}
