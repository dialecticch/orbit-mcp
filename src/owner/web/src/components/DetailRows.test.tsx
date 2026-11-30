import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { EvidenceValue } from "./DetailRows";

it("preserves exact nested transaction evidence in labeled rows and ordered calls", () => {
  const address="0x1111111111111111111111111111111111111111";
  const html=renderToStaticMarkup(<EvidenceValue value={[{to:address,value:"200000000000000",data:"0x1234",limits:{per_call:"1000000000000000000"}}]}/>);
  expect(html).toContain('<ol'); expect(html).toContain('<dt>to</dt>');
  for(const value of [address,"200000000000000","0x1234","1000000000000000000"])expect(html).toContain(value);
  expect(html).not.toContain('<pre');
});

it("renders opaque response text safely without dropping lines", () => {
  const html=renderToStaticMarkup(<EvidenceValue value={'<script>unsafe</script>\nnot confirmed'}/>);
  expect(html).toContain('&lt;script&gt;unsafe&lt;/script&gt;');expect(html).toContain('not confirmed');expect(html).not.toContain('<script>');
});
