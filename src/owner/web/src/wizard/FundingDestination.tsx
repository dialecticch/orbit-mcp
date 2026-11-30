import './setupIntegration.css';
import {useEffect,useState,type ReactNode} from 'react';
import QRCode from 'qrcode';
import {Address} from './Address';
import {ChainIcon,chainName} from '../console/ChainIcon';
export const fundingChainName=(chain:string|null)=>chain?chainName(chain):'Network not selected';
function AddressQr({value}:{value:string}){
 const [href,setHref]=useState<string|null>(null);
 useEffect(()=>{let alive=true;QRCode.toDataURL(value,{margin:1,width:168}).then(url=>{if(alive)setHref(url);}).catch(()=>{});return()=>{alive=false;};},[value]);
 return href?<img className="wz-qr" src={href} width={168} height={168} alt={`QR code: ${value}`}/>:null;
}
/** Shared presentation only. The caller supplies the exact observed recipient and status. */
export function FundingDestination({title,description,note,address,chain,label,amount,amountNote,status,children}:{title:string;description:string;/** A quiet line under the description, about what to send. */note?:string;address:string|null;chain:string|null;label:string;amount?:string|null;amountNote?:string;status?:ReactNode;children?:ReactNode}){
 const valid=!!address&&/^0x[0-9a-fA-F]{40}$/.test(address)&&!/^0x0{40}$/i.test(address);
 return <section className="wz-stop" data-stop="fund"><h2 className="wz-h">{title}</h2><p className="wz-lede">{description}</p>{note&&<p className="wz-small wz-muted funding-note" data-funding-note="">{note}</p>}<p className="funding-network">{chain&&<ChainIcon chain={chain}/>}<span>{fundingChainName(chain)}</span></p>{amount!=null&&<p className="quiet-gas">{amount}</p>}{amountNote&&<p className="wz-small wz-muted">{amountNote}</p>}<div className="funding-destination"><Address key={address} value={valid?address:null} label={label}/>{valid&&<AddressQr key={`qr:${address}`} value={address!}/>}</div>{!valid&&<p role="alert">The destination address is unavailable. Verify it before sending funds.</p>}{status&&<p className="wz-small" role="status">{status}</p>}{children}</section>;
}
