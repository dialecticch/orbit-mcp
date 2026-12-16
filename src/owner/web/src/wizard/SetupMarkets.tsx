import {MarketsChoice} from '../components/MarketsChoice';
/** The setup's market step. Leaving without a market means changing the packages. */
export function SetupMarkets({safe,onSaved}:{safe:string;onSaved:()=>void}) {
 return <section className="wz-stop" data-stop="markets" aria-label="Choose markets">
  <h2 className="wz-h">Choose markets</h2>
  <p className="wz-lede">Hyperliquid · USDC margin</p>
  <MarketsChoice safe={safe} onSaved={onSaved}/>
 </section>;
}
