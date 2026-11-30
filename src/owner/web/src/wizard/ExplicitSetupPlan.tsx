import { useEffect, useState } from "react";
import { PackageSelection } from "./PackageSelection";

const NO_REQUIRED_PACKAGES: string[] = [];
/** A network without the Safe app's queue (HyperEVM): the setup is approved from a file in the Safe app, the only route there,
 *  so it is said, not asked. Adding a network starts from the source wallet's packages this network offers (`preselect`). */
export function ExplicitSetupPlan({chain, selected, onSelected, onReady, preselect}: {
  chain: string; selected: string[]; onSelected: (ids:string[])=>void; onReady:(ready:boolean)=>void;
  /** The source wallet's packages, adding a network; only those this network offers are picked, once. */ preselect?: readonly string[];
}) {
  const [available,setAvailable]=useState(false);
  useEffect(()=>onReady(available&&selected.length>0),[available,selected,onReady]);
  return <>
    <PackageSelection chain={chain} required={NO_REQUIRED_PACKAGES} selected={selected} onSelected={onSelected} onAvailability={setAvailable} showAll selectByDefault={!!preselect?.length} defaults={preselect}/>
    {!available&&<p className="wz-small">Ask your agent to connect package access for this wallet, then check again. Do not paste credentials into chat.</p>}
    {available&&selected.length===0&&<p className="wz-small">Choose at least one package.</p>}
    <p className="wz-small wz-muted">You approve this setup in your Safe app with a file Orbit prepares. Downloading it doesn’t run it.</p>
  </>;
}
