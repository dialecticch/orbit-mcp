import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { PackageCard } from "./PackagesPanel";

vi.hoisted(() => vi.stubGlobal("location", { href: "http://localhost/", search: "" }));

const row = { package_id: "curator/example", version: "0.1.1", name: "Example", curator: { id: "curator", pubkey: "test" }, content_only: true, installed_on: ["test-safe"], update_available: true };

describe("published package updates", () => {
  it("allows an installed package to adopt a newer served version", () => {
    const html = renderToStaticMarkup(<PackageCard p={row} safe="test-safe" onChanged={() => {}} />);
    expect(html).toContain('<button class="primary">Update</button>');
  });
  it("does not offer a duplicate install when the served version is already installed", () => {
    const html = renderToStaticMarkup(<PackageCard p={{ ...row, update_available: false }} safe="test-safe" onChanged={() => {}} />);
    expect(html).toContain('<button class="primary" disabled="">Install</button>');
  });
});
