import { useState } from "react";
import { Check, Copy } from "lucide-react";
import type { InboundStatus } from "../types";

export function CopyButton({
  text,
  label = "复制",
  copiedLabel = "已复制",
  className = "btn",
}: {
  text: string;
  label?: string;
  copiedLabel?: string;
  className?: string;
}) {
  const [copied, setCopied] = useState(false);

  async function handleCopy() {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
      } else {
        const input = document.createElement("textarea");
        input.value = text;
        input.setAttribute("readonly", "");
        input.style.position = "fixed";
        input.style.opacity = "0";
        document.body.appendChild(input);
        input.select();
        document.execCommand("copy");
        document.body.removeChild(input);
      }
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    } catch {
      /* Clipboard access may be unavailable in restricted contexts. */
    }
  }

  return (
    <button
      type="button"
      className={className}
      aria-label={`${label} ${text}`}
      onClick={() => void handleCopy()}
    >
      {copied ? (
        <Check size={14} aria-hidden="true" />
      ) : (
        <Copy size={14} aria-hidden="true" />
      )}
      {copied ? copiedLabel : label}
    </button>
  );
}

export function isWildcardListen(listen: string): boolean {
  return listen.startsWith("0.0.0.0:") || listen.startsWith("[::]:");
}

export function isLoopbackListen(listen: string): boolean {
  return (
    listen.startsWith("127.") ||
    listen.startsWith("[::1]:") ||
    listen.startsWith("localhost:")
  );
}

export function formatClientAddress(listen: string): string {
  if (listen.startsWith("0.0.0.0:")) {
    const port = listen.slice("0.0.0.0:".length);
    return `127.0.0.1:${port}`;
  }
  if (listen.startsWith("[::]:")) {
    const port = listen.slice("[::]:".length);
    return `[::1]:${port}`;
  }
  return listen;
}

export function inboundProxyUrls(entry: InboundStatus): {
  label: string;
  url: string;
  curl: string;
}[] {
  if (!entry.listen) return [];
  const addr = formatClientAddress(entry.listen);
  const auth = entry.auth_enabled ? "<user>:<pass>@" : "";
  if (entry.protocol === "mixed") {
    const httpUrl = `http://${auth}${addr}`;
    const socksUrl = `socks5h://${auth}${addr}`;
    return [
      {
        label: "HTTP / HTTPS 网页代理",
        url: httpUrl,
        curl: `curl --proxy ${httpUrl} https://example.com/`,
      },
      {
        label: "SOCKS5 代理",
        url: socksUrl,
        curl: `curl --proxy ${socksUrl} https://example.com/`,
      },
    ];
  }
  const scheme = entry.protocol === "socks5" ? "socks5h" : entry.protocol;
  const url = `${scheme}://${auth}${addr}`;
  return [
    {
      label:
        entry.protocol === "socks5"
          ? "SOCKS5 代理"
          : entry.protocol === "https"
            ? "HTTPS 代理"
            : "HTTP / HTTPS 网页代理",
      url,
      curl: `curl --proxy ${url} https://example.com/`,
    },
  ];
}
