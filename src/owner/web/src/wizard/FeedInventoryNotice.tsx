import type {SafeFundingRead} from './setupIntegration';
export function FeedInventoryNotice({funding}:{funding:SafeFundingRead|null|undefined}) {
 const inventory=funding?.feedInventory;
 return <p className="wz-small" role="status">{inventory?.complete?'Complete active-feed inventory for this wallet.':<>Known active feeds only; additional tokens may be missing. {inventory?.note??'Inventory completeness is unavailable.'} Use Check wallet balances to refresh.</>}</p>;
}
