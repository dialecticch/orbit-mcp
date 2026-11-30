import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import { act, create } from "react-test-renderer";
import { BrowserAccessChoice } from "./BrowserAccessChoice";
import { RecoveryBackup } from "./RecoveryBackup";

it("opens and closes recovery without switching chat mode or reading secrets", async () => {
  const choose = vi.fn(async () => {});
  const fetch = vi.fn().mockResolvedValue({ok:true,json:async()=>({can_acknowledge:false,saved_by_user:false,delivery_revision:null})});
  vi.stubGlobal('fetch', fetch);
  const view = create(<BrowserAccessChoice surface="chat" onChoose={choose} />);
  try {
    await act(async () => view.root.findAllByType('button').find(button => button.children.includes('Recovery backup'))!.props.onClick());
    expect(view.root.findAllByType(RecoveryBackup)).toHaveLength(1);
    await act(async()=>{await vi.waitFor(()=>expect(fetch).toHaveBeenCalledOnce());});
    expect(fetch.mock.calls[0][0]).toBe('/api/recovery/status');
    expect(fetch.mock.calls[0][1].method).toBeUndefined();
    expect(choose).not.toHaveBeenCalled();
    act(() => view.root.findByType(RecoveryBackup).props.onSaved());
    expect(view.root.findAllByType(RecoveryBackup)).toHaveLength(0);
    expect(choose).not.toHaveBeenCalled();
  } finally {
    view.unmount();
    vi.unstubAllGlobals();
  }
});

it("asks one browser or chat question without an environment questionnaire", () => {
  const html = renderToStaticMarkup(<BrowserAccessChoice onChoose={async () => {}} />);
  expect(html).toContain("Continue in chat");
  expect(html).toContain("Use wizard");
  expect(html).toContain("remote host or VM");
  expect(html.match(/<button/g)).toHaveLength(2);
  expect(html).not.toContain("secure forward");
  expect(html).not.toContain("on Orbit");
});

it("allows returning from chat to the wizard without proving browser access", () => {
  const html = renderToStaticMarkup(<BrowserAccessChoice surface="chat" onChoose={async () => {}} />);
  expect(html).toContain("Your progress is saved");
  expect(html).toContain("Use wizard");
  expect(html.match(/<button/g)).toHaveLength(2);
  expect(html).toContain("Recovery backup");
});
