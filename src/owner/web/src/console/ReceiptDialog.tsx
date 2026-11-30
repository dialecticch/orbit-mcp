// The receipt, shown in a frame with no scripts and no access to this
// page (sandbox with no permissions), so what the billing service sent can't
// act as the owner page. Saving is a download of the file, never opened here.
import {useEffect,useState} from 'react';
import {Notice} from './ui';

export function ReceiptFrame({html}:{html:string}) {
  return <iframe title="Receipt" sandbox="" srcDoc={html} data-receipt-frame style={{width:'100%',minHeight:420,border:0,background:'#fff'}}/>;
}

export function ReceiptDialog({html,onClose}:{html:string;onClose:()=>void}) {
  const [href,setHref]=useState<string|null>(null);
  useEffect(()=>{
    // A download link for the file; the browser saves it and never renders it on this page.
    let u:string|null=null;
    try{u=URL.createObjectURL(new Blob([html],{type:'application/octet-stream'}));setHref(u);}catch{setHref(null);}
    return()=>{if(u)try{URL.revokeObjectURL(u);}catch{/* nothing to free */}};
  },[html]);
  return <div role="dialog" aria-modal="true" aria-label="Receipt" className="v-card" data-receipt-dialog style={{position:'fixed',inset:'5% 10%',zIndex:50,overflow:'auto',padding:16}}>
    <ReceiptFrame html={html}/>
    <span className="v-pk-tags">{href&&<a className="v-btn" href={href} download="receipt.html">Download</a>}<button type="button" className="v-btn primary" onClick={onClose}>Close</button></span>
  </div>;
}

export function ReceiptWords({words}:{words:string}) {return <Notice>{words}</Notice>;}
