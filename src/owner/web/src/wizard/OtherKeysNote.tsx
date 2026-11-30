// A wallet's recorded approval keys that are not the wallet connected on this page, called out in one plain line
// under the list of keys, before the owner funds or approves. Nothing while no wallet is connected, or when every
// key is the connected wallet.
import {useAccount} from 'wagmi';
import {otherKeysLine} from '../console/setupChecklist';
import {AddressText} from './Address';

export function OtherKeysNote({owners,chain}:{owners:string[];chain:string|number|null}) {
 const {address}=useAccount();
 const line=otherKeysLine(owners,address);
 return line?<p className="wz-small" data-other-keys=""><AddressText text={line} chain={chain}/></p>:null;
}
