import { isValidElement, useDeferredValue, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { openUrl } from "@tauri-apps/plugin-opener";
import { CopyIcon } from "../icons";
import { clip } from "../lib/clipboard";
import { toast } from "../model/toast";
import { translate } from "../i18n";

/// Recursively join the plain text of a React node tree — used to grab the
/// code text out of the `<pre><code>` subtree for the copy button.
function flattenText(node: ReactNode): string {
  if (node == null || typeof node === "boolean") return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(flattenText).join("");
  if (isValidElement(node)) {
    return flattenText((node.props as { children?: ReactNode })?.children);
  }
  return "";
}

/// Extract the `language-xyz` tag out of a `<code>` element rendered by remark.
function codeLanguage(codeEl: ReactNode): string {
  if (!isValidElement(codeEl)) return "";
  const className = (codeEl.props as { className?: unknown })?.className;
  const m = typeof className === "string" ? /language-([\w+-]+)/.exec(className) : null;
  return m ? m[1] : "";
}

/// react-markdown component overrides: external links open via the Tauri
/// opener plugin, inline code gets a pill style and fenced code blocks get a
/// header with a language label + copy button.
const markdownComponents: Components = {
  a({ href, children }) {
    return (
      <a
        href={href}
        target="_blank"
        rel="noreferrer noopener"
        onClick={(e) => {
          e.preventDefault();
          // Only hand http(s) links to the OS opener; anything else (file:,
          // javascript:, data:, custom schemes) stays inert so untrusted
          // Markdown from AI replies can never trigger a local app/path open.
          if (href && (href.startsWith("http://") || href.startsWith("https://"))) {
            void openUrl(href);
          }
        }}
      >
        {children}
      </a>
    );
  },
  code({ className, children }) {
    const isBlock = typeof className === "string" && /^language-[\w+-]+/.test(className);
    return isBlock ? (
      <code className={className}>{children}</code>
    ) : (
      <code className="md-code-inline">{children}</code>
    );
  },
  pre({ children }) {
    // `children` is the <code> element produced by remark; keep it intact
    // inside a wrapper that adds the language label + copy button.
    const lang = codeLanguage(children) || "text";
    const text = flattenText(children);
    return (
      <div className="md-codeblock">
        <div className="md-codeblock-head">
          <span className="md-codeblock-lang">{lang}</span>
          <button
            type="button"
            className="md-codeblock-copy"
            onClick={async () => {
              try {
                await clip.write(text);
                toast.ok("Copied");
              } catch (e) {
                toast.err(String(e));
              }
            }}
          >
            <CopyIcon className="size-3.5" />
            {translate("Copy code")}
          </button>
        </div>
        <pre>{children}</pre>
      </div>
    );
  },
};

/// Markdown renderer for AI assistant replies. Uses GitHub-flavoured
/// Markdown (tables, task lists, strikethrough) and defers re-rendering so
/// a streaming token flood does not block input/buttons on every keystroke.
export function Markdown({ children, className }: { children: string; className?: string }) {
  const deferred = useDeferredValue(children);
  return (
    <div className={className ? `md-body ${className}` : "md-body"}>
      <ReactMarkdown remarkPlugins={[remarkGfm]} components={markdownComponents}>
        {deferred}
      </ReactMarkdown>
    </div>
  );
}
