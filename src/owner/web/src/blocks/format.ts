/** Dollars with a real minus sign. Small amounts keep cents. */
export function usd(v:number,cents?:boolean):string {
 const c=cents??Math.abs(v)<10;
 return `${v<0?'-':''}$${Math.abs(v).toLocaleString('en-US',{minimumFractionDigits:c?2:0,maximumFractionDigits:c?2:0})}`;
}
/** Whole percent; something there but under 1% says so. Same rule as console/ui/Donut shareText. */
export function share(v:number,total:number):string {
 if(!(total>0)||!(v>0))return '0%';
 const p=v/total*100;
 return p<1?'<1%':`${Math.round(p)}%`;
}
