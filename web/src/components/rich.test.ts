import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Rich } from "./ui";

const html = (text: string) => renderToStaticMarkup(createElement(Rich, { text }));

describe("Rich", () => {
  it("renders a fenced block as one block, not stray backticks", () => {
    const h = html("The contents were:\n```\nline one\nline two\n```\ndone");
    expect(h).toContain('<span class="cb">line one\nline two</span>');
    expect(h).not.toContain("`");
  });
  it("drops a language tag and keeps inline spans", () => {
    const h = html("run `ls` then\n```sh\nls -l\n```");
    expect(h).toContain('<code class="c">ls</code>');
    expect(h).toContain('<span class="cb">ls -l</span>');
  });
});
