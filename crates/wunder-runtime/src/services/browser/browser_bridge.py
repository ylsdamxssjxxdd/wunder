# AI生成
#!/usr/bin/env python3
"""Wunder browser bridge over JSON-line stdio.

The runtime side stays in Python/Playwright while the Rust side owns
session/tab orchestration and public contracts. Three things are enforced here
rather than only in Rust, because a browser can always reach a URL the caller
never named, and can always show things the outer document does not contain:

* the URL policy is applied to every request the browser makes (redirects,
  subresources, script-driven fetch/navigation, popups), not just the entry URL;
* the snapshot and page read cover every frame Playwright can reach plus the
  open shadow roots inside each frame, and every ref records the frame it came
  from so the action can address it again;
* popups and `window.open` targets are adopted into the tab list, so a tab the
  model can see is also a tab it can focus and close.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import hmac
import ipaddress
import json
import mimetypes
import os
import platform
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import traceback
import urllib.request
from collections import OrderedDict, deque
from pathlib import Path
from urllib.parse import quote, unquote, urlparse

# Playwright 1.40 needs Node >=16. The Win7 supplement replaces Playwright's
# x64 driver node with a 32-bit Node 16 build; Node 16 otherwise refuses to
# start on Windows 7 unless this platform gate is skipped.
os.environ.setdefault("NODE_SKIP_PLATFORM_CHECK", "1")
# The Win7 pack ships 32-bit Supermium under opt/browser/chrome-win.
# Playwright applies a host-dependency gate on x64 Windows that would
# otherwise reject the Win7 browser before launch.
if sys.platform == "win32":
    os.environ.setdefault("PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS", "1")

# A constant-time revision check precedes every ref action. Mutation observers
# cover the document and open shadow roots without rescanning the DOM per click.
# The document token changes across full navigations; iframe identity/URL is
# included by Python so a frame replacement invalidates its old selectors too.
PAGE_STATE_JS = """() => {
  const key = Symbol.for('wunder.browser.page-state.v1');
  let state = window[key];
  if (!state || state.document !== document) {
    state = { document, token: Date.now().toString(36) + Math.random().toString(36),
              revision: 0, roots: new WeakSet() };
    state.observer = new MutationObserver(() => { state.revision += 1; });
    state.observe = root => {
      if (!state.roots.has(root)) {
        state.roots.add(root);
        state.observer.observe(root, {subtree:true, childList:true,
                                     attributes:true, characterData:true});
      }
    };
    state.observe(document);
    window[key] = state;
    const attach = Element.prototype.attachShadow;
    if (attach) {
      Element.prototype.attachShadow = function(options) {
        const root = attach.call(this, options);
        state.revision += 1;
        if (options && options.mode === 'open') state.observe(root);
        return root;
      };
    }
  }
  if (state.observer.takeRecords().length) state.revision += 1;
  return [state.token, state.revision, location.href];
}"""

# Runs inside one frame: open shadow roots are traversed here because they share
# the frame's document; nested frames are handled by the caller so each gets its
# own execution context and selector namespace.
SNAPSHOT_JS = """(opts) => {
  const lines = [];
  const refs = [];
  let localCounter = 0;
  const seenTexts = new Set();
  const seenInteractive = new Set();
  let duplicates = 0;
  let used = 0;
  let visited = 0;
  let truncated = false;
  function push(line) {
    const cost = line.length + (lines.length ? 1 : 0);
    if (used + cost > opts.max_chars) { truncated = true; return false; }
    lines.push(line); used += cost; return true;
  }

  const escape = (value) => (window.CSS && CSS.escape ? CSS.escape(value) : String(value));

  function cssPath(el, stopNode) {
    const parts = [];
    let node = el;
    while (node && node.nodeType === Node.ELEMENT_NODE && node !== stopNode) {
      if (node.id) {
        parts.unshift('#' + escape(node.id));
        break;
      }
      let part = node.tagName.toLowerCase();
      if (node.classList.length > 0) {
        const classes = Array.from(node.classList)
          .filter(Boolean)
          .slice(0, 2)
          .map((name) => '.' + escape(name))
          .join('');
        part += classes;
      }
      const parent = node.parentElement;
      if (parent) {
        const siblings = Array.from(parent.children).filter(
          (child) => child.tagName === node.tagName
        );
        if (siblings.length > 1) {
          part += ':nth-of-type(' + (siblings.indexOf(node) + 1) + ')';
        }
      }
      parts.unshift(part);
      node = parent;
    }
    return parts.join(' > ');
  }

  function isVisible(el) {
    if (!(el instanceof HTMLElement)) return false;
    let style = null;
    try {
      style = window.getComputedStyle(el);
    } catch (e) {
      return false;
    }
    if (!style || style.display === 'none' || style.visibility === 'hidden') return false;
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  }

  function roleOf(el) {
    const explicit = el.getAttribute && el.getAttribute('role');
    if (explicit) return explicit;
    const tag = el.tagName.toLowerCase();
    if (tag === 'a') return 'link';
    if (tag === 'button') return 'button';
    if (tag === 'input') {
      const type = (el.getAttribute('type') || 'text').toLowerCase();
      if (['submit', 'button', 'reset'].includes(type)) return 'button';
      if (type === 'checkbox') return 'checkbox';
      if (type === 'radio') return 'radio';
      return 'textbox';
    }
    if (tag === 'textarea') return 'textbox';
    if (tag === 'select') return 'combobox';
    if (tag === 'option') return 'option';
    if (tag === 'img') return 'image';
    return tag;
  }

  function nameOf(el) {
    const attrs = [
      el.getAttribute('aria-label'),
      el.getAttribute('alt'),
      el.getAttribute('title'),
      el.getAttribute('placeholder'),
    ].filter(Boolean);
    if (attrs.length > 0) return String(attrs[0]).trim().slice(0, 200);
    if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement) {
      // Names remain stable after filling; values (including passwords) are
      // user data, never a fallback accessibility label.
      const label = el.labels && el.labels[0];
      if (label) return String(label.innerText || label.textContent || '').trim().slice(0, 200);
      if (el instanceof HTMLInputElement) {
        if (['submit', 'button', 'reset'].includes(el.type)) return String(el.value || el.type).slice(0, 200);
        return el.type === 'password' ? 'password' : 'textbox';
      }
      if (el instanceof HTMLTextAreaElement) return 'textbox';
      return 'select';
    }
    const text = (el.innerText || el.textContent || '').replace(/\\s+/g, ' ').trim();
    return text.slice(0, 200);
  }

  function isInteractive(el) {
    if (!(el instanceof HTMLElement)) return false;
    if (el.matches('a[href], button, textarea, select, summary')) return true;
    if (el.matches('input:not([type=hidden])')) return true;
    if (el.hasAttribute('contenteditable')) return true;
    const role = (el.getAttribute('role') || '').toLowerCase();
    if (['button', 'link', 'textbox', 'checkbox', 'radio', 'tab', 'switch', 'menuitem'].includes(role)) {
      return true;
    }
    const tabindex = el.getAttribute('tabindex');
    return tabindex !== null && tabindex !== '-1';
  }

  // A form field without its current value is unusable: the model cannot tell
  // whether its own typing landed, so it either retypes or pays for a
  // screenshot. Report the value as state after the name; passwords stay
  // masked because names and state both reach the model transcript.
  function quoteValue(value) {
    const text = String(value == null ? '' : value).replace(/\\s+/g, ' ').trim();
    if (!text) return '';
    const clipped = text.length > 120 ? text.slice(0, 117) + '...' : text;
    return ' = "' + clipped.replace(/"/g, '\\"') + '"';
  }

  function stateOf(el, role) {
    if (el instanceof HTMLInputElement) {
      const type = (el.type || 'text').toLowerCase();
      if (type === 'checkbox' || type === 'radio') return el.checked ? ' checked' : ' unchecked';
      if (type === 'password') return el.value ? ' = "********"' : '';
      if (['submit', 'button', 'reset', 'file', 'image'].includes(type)) return '';
      return quoteValue(el.value);
    }
    if (el instanceof HTMLTextAreaElement) return quoteValue(el.value);
    if (el instanceof HTMLSelectElement) {
      const option = el.selectedOptions && el.selectedOptions[0];
      return option ? quoteValue(option.text) : '';
    }
    const editable = el.getAttribute && el.getAttribute('contenteditable');
    if (editable !== null && editable !== 'false') {
      return quoteValue((el.innerText || '').replace(/\\s+/g, ' ').trim().slice(0, 120));
    }
    return '';
  }

  function lineFor(format, role, name, ref, state) {
    const safeName = name || role;
    const suffix = state || '';
    if (format === 'aria') {
      return '- role=' + role + ' name="' + safeName + '"' + suffix + ' [ref=' + ref + ']';
    }
    if (format === 'ai') {
      return role + ' "' + safeName + '"' + suffix + ' [ref=' + ref + ']';
    }
    return '- ' + role + ' "' + safeName + '"' + suffix + ' [ref=' + ref + ']';
  }

  // selectorPrefix carries the shadow-host chain. Playwright selectors use
  // `>>` between engine segments; `>>>` is not valid selector syntax.
  function walkRoot(root, stopNode, selectorPrefix, depth) {
    if (!root || depth > 8) return;
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
    while (walker.nextNode()) {
      if (truncated || ++visited > 12000) { truncated = true; return; }
      const node = walker.currentNode;
      if (!(node instanceof HTMLElement) || !isVisible(node)) continue;
      const tag = node.tagName.toLowerCase();
      const interactive = isInteractive(node);
      const needsSelector = interactive || node.shadowRoot || tag === 'iframe' || tag === 'frame';
      const own = needsSelector ? cssPath(node, stopNode) : '';
      const selector = selectorPrefix ? selectorPrefix + ' >> ' + own : own;

      if (tag === 'iframe' || tag === 'frame') {
        const src = node.getAttribute('src') || '';
        if (seenTexts.has('frame:' + src + ':' + selector)) continue;
        seenTexts.add('frame:' + src + ':' + selector);
        push('## nested frame (listed separately) src=' + (src || 'about:blank'));
        continue;
      }

      const role = roleOf(node);
      const needsName = interactive || /^H[1-6]$/.test(node.tagName) ||
        (!opts.compact && node.matches('p, li, td, th, label'));
      const name = needsName ? nameOf(node) : '';
      if (interactive) {
        if (opts.interactive) {
          const state = stateOf(node, role);
          const named = !!String(name || '').trim();
          const meaningful =
            named || ['textbox', 'combobox', 'checkbox', 'radio', 'switch', 'tab', 'menuitem'].includes(role);
          // Repeated nav/footer links produce dozens of identical lines.
          // Keep the first ref for each role+name+state and count the rest;
          // unnamed links and icon buttons add no actionable information.
          const key = role + '\\u0000' + name + '\\u0000' + state;
          if (!meaningful || seenInteractive.has(key)) {
            duplicates += 1;
          } else {
            seenInteractive.add(key);
            localCounter += 1;
            const ref = opts.ref_prefix + 'e' + (opts.ref_start + localCounter);
            if (!push(lineFor(opts.fmt, role, name, ref, state))) return;
            refs.push({
              ref: ref,
              role: role,
              name: name,
              selector: selector,
              tag: tag,
            });
          }
        }
      } else if (/^H[1-6]$/.test(node.tagName)) {
        if (name && !seenTexts.has(name)) {
          push('## ' + name);
          seenTexts.add(name);
        }
      } else if (!opts.compact && node.matches('p, li, td, th, label')) {
        if (name && !seenTexts.has(name)) {
          push(name);
          seenTexts.add(name);
        }
      }

      if (node.shadowRoot) {
        const state = window[Symbol.for('wunder.browser.page-state.v1')];
        if (state) state.observe(node.shadowRoot);
        walkRoot(node.shadowRoot, node.shadowRoot, selector, depth + 1);
      }
    }
  }

  if (document.body) walkRoot(document.body, document.body, '', 0);
  return { lines: lines, refs: refs, count: localCounter, truncated: truncated, duplicates: duplicates };
}"""

# Selector of the element handed in as an argument, used to address the frame
# host element from its parent frame.
HOST_PATH_JS = """(el) => {
  const escape = (value) => (window.CSS && CSS.escape ? CSS.escape(value) : String(value));
  const parts = [];
  let node = el;
  while (node && node.nodeType === Node.ELEMENT_NODE) {
    if (node.id) {
      parts.unshift('#' + escape(node.id));
      break;
    }
    let part = node.tagName.toLowerCase();
    const parent = node.parentElement;
    if (parent) {
      const siblings = Array.from(parent.children).filter(
        (child) => child.tagName === node.tagName
      );
      if (siblings.length > 1) {
        part += ':nth-of-type(' + (siblings.indexOf(node) + 1) + ')';
      }
    }
    parts.unshift(part);
    node = parent;
  }
  return parts.join(' > ');
}"""

READABLE_JS = """(opts) => {
  // Keep pagination stateless: walk the current DOM again and emit only the
  // requested window.  Storing whole page text per tab would turn a long-lived
  // browser session into an unbounded cache.
  const offset = Math.max(0, Number(opts && opts.offset) || 0);
  const maxChars = Math.max(0, Number(opts && opts.maxChars) || 0);
  const stopAfter = Math.max(0, Number(opts && opts.stopAfter) || Number.MAX_SAFE_INTEGER);
  const collect = opts && opts.collect !== false;
  const lines = [];
  const skip = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'SVG', 'CANVAS', 'IFRAME', 'FRAME']);
  const seen = new Set();
  const radioGroupsSeen = new Set();
  let produced = 0;
  let emitted = 0;
  let visited = 0;
  let truncated = false;
  let stopped = false;

  function advanceCodePoints(value, start, count) {
    let index = start;
    for (let seen = 0; seen < count && index < value.length; seen += 1) {
      const code = value.codePointAt(index);
      index += code > 0xFFFF ? 2 : 1;
    }
    return index;
  }

  function push(text, allowRepeat) {
    const value = (text || '').replace(/\\s+/g, ' ').trim();
    // 正文里重复出现的导航/页脚要去重，但表格行必须逐行保留：
    // 两条记录内容一模一样时，去重会静默吞掉一行数据。
    if (!value) return;
    if (allowRepeat !== true) {
      if (seen.has(value)) return;
      seen.add(value);
    }
    const line = (produced ? '\\n' : '') + value;
    if (produced >= stopAfter) { stopped = true; return; }
    const bounded = line.slice(0, stopAfter - produced);
    const start = produced;
    const end = start + bounded.length;
    if (collect && emitted >= maxChars && end > offset) { stopped = true; return; }
    if (collect && emitted < maxChars && end > offset && start < offset + maxChars) {
      let from = Math.max(0, offset - start);
      let to = advanceCodePoints(line, from, maxChars - emitted);
      // JS strings use UTF-16. Never let a cursor window return one half of
      // an astral character, because JSON transport would replace it and make
      // successive pages impossible to join losslessly.
      if (from > 0 && from < line.length && /[\\uDC00-\\uDFFF]/.test(line.charAt(from)) && /[\\uD800-\\uDBFF]/.test(line.charAt(from - 1))) from += 1;
      if (to > from && to < line.length && /[\\uD800-\\uDBFF]/.test(line.charAt(to - 1)) && /[\\uDC00-\\uDFFF]/.test(line.charAt(to))) to -= 1;
      const part = line.slice(from, to);
      if (part) { lines.push(part); emitted += Array.from(part).length; }
      if (to < line.length) stopped = true;
    }
    produced = end;
    if (bounded.length < line.length) stopped = true;
  }

  // label 的 innerText 会带上控件自身的内容（下拉框把每个 option 的文字都算进去，
  // 得到 '档位 基础档 标准档'），所以只收文字节点、跳过控件子树。
  function labelText(node, control) {
    if (!node) return '';
    let out = '';
    for (const child of node.childNodes || []) {
      if (child === control) continue;
      if (child.nodeType === Node.TEXT_NODE) { out += child.textContent || ''; continue; }
      if (child.nodeType !== Node.ELEMENT_NODE) continue;
      if (child.tagName === 'SELECT' || child.tagName === 'INPUT' || child.tagName === 'TEXTAREA' || child.tagName === 'OPTION') continue;
      out += labelText(child, control);
    }
    return out;
  }

  function fieldLabel(el) {
    const direct = el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.getAttribute('title');
    if (direct && direct.trim()) return direct.trim();
    if (el.labels && el.labels.length) {
      const text = labelText(el.labels[0], el).trim();
      if (text) return text;
    }
    const name = el.getAttribute('name');
    return name && name.trim() ? name.trim() : '';
  }

  function walk(node, depth) {
    if (!node || truncated || stopped) return;
    if (depth > 128) { truncated = true; return; }
    if (++visited > 12000) { truncated = true; return; }
    if (node.nodeType === Node.TEXT_NODE) {
      push(node.textContent);
      return;
    }
    if (node.nodeType === Node.DOCUMENT_FRAGMENT_NODE) {
      for (const child of node.childNodes) { if (truncated || stopped) break; walk(child, depth + 1); }
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) return;
    const el = node;
    if (skip.has(el.tagName)) return;
    const isHeading = /^H[1-6]$/.test(el.tagName);
    if (isHeading) { push('## ' + (el.innerText || el.textContent || '')); return; }
    else if (el.tagName === 'LI') { push('- ' + (el.innerText || el.textContent || '')); return; }
    else if (el.tagName === 'TABLE') {
      // Walking a table cell by cell flattens it into a column of loose values,
      // so "12ms" no longer says which row it belongs to. Emit one line per row
      // with cells joined, which keeps the pairing readable in plain text.
      const occupied = [];
      let emittedRows = 0;
      for (const tr of el.querySelectorAll('tr')) {
        const cells = [];
        let column = 0;
        // 上方 rowspan 还没结束的列要留空位，否则这一行整体左移。
        const fillSpanning = () => {
          while (occupied[column] > 0) {
            cells.push('');
            occupied[column] -= 1;
            column += 1;
          }
        };
        for (const cell of tr.children) {
          if (cell.tagName !== 'TD' && cell.tagName !== 'TH') continue;
          fillSpanning();
          const colspan = Math.max(1, Math.min(64, Number(cell.colSpan) || 1));
          const rowspan = Math.max(1, Math.min(512, Number(cell.rowSpan) || 1));
          cells.push(String(cell.innerText || cell.textContent || ''));
          // colspan 合并列同样要补位，否则后面的列也对不上。
          for (let extra = 1; extra < colspan; extra += 1) cells.push('');
          if (rowspan > 1) {
            for (let offset = 0; offset < colspan; offset += 1) occupied[column + offset] = rowspan - 1;
          }
          column += colspan;
        }
        fillSpanning();
        if (cells.some((value) => value.trim())) {
          push(cells.join(' | '), true);
          emittedRows += 1;
        }
      }
      // push() 不返回值，不能靠它决定是否继续；否则同一张表会被再走一遍子节点，
      // 行列关系又丢一次。
      if (emittedRows > 0) return;
    }
    else if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT') {
      // 表单控件的值只存在 value 里，纯文本遍历看不到；补这一行，模型才能确认
      // 自己填进去的内容真的生效了。
      const kind = String(el.getAttribute('type') || (el.tagName === 'SELECT' ? 'select' : 'text')).toLowerCase();
      const fieldName = el.getAttribute('name') || '';
      const label = fieldLabel(el);
      const named = label ? ' "' + label + '"' : '';
      if (kind === 'radio') {
        // 单选组每个选项各占一个 input，逐个输出会把「性别」拆成两行，且看不出
        // 它们互斥；这里按 name 合并成一行并标出当前选中项。
        if (fieldName && radioGroupsSeen.has(fieldName)) return;
        const members = fieldName ? Array.prototype.slice.call(document.getElementsByName(fieldName)) : [el];
        const options = [];
        for (const member of members) {
          if (!member || member.nodeType !== Node.ELEMENT_NODE) continue;
          if (String(member.getAttribute('type') || '').toLowerCase() !== 'radio') continue;
          const text = labelText(member.labels && member.labels[0], member).trim() || String(member.value || '');
          if (!text) continue;
          options.push((member.checked ? '(已选) ' : '') + text);
        }
        if (options.length) {
          const groupName = (el.getAttribute('aria-label') || '').trim() || fieldName;
          push('- radiogroup' + (groupName ? ' "' + groupName + '"' : '') + ' ' + options.join(' / '));
        }
        if (fieldName) radioGroupsSeen.add(fieldName);
        return;
      }
      if (kind === 'checkbox') {
        push('- checkbox' + named + ' ' + (el.checked ? '已勾选' : '未勾选'));
      } else if (kind === 'submit' || kind === 'button' || kind === 'reset') {
        push('- button' + named + ' "' + String(el.value || '') + '"');
      } else if (kind !== 'hidden' && kind !== 'file') {
        // select 的 value 是 option 的 value 属性（常是 1/2/abc 这类编码），
        // 真正可读的是选中项的文字。
        const chosen = [];
        for (const option of (el.tagName === 'SELECT' && el.selectedOptions) || []) {
          const text = String(option.textContent || '').trim();
          if (text) chosen.push(text);
        }
        const value = chosen.length ? chosen.join(' / ') : String(el.value || '');
        const shown = kind === 'password' && value ? '***' : value;
        push('- ' + (el.tagName === 'SELECT' ? 'selectbox' : 'textbox') + named + ' = "' + shown + '"');
      }
      return;
    }
    else if (el.childNodes && el.childNodes.length === 0) push(el.innerText || el.textContent || '');
    if (el.shadowRoot) walk(el.shadowRoot, depth + 1);
    for (const child of el.childNodes || []) { if (truncated || stopped) break; walk(child, depth + 1); }
  }

  // The main landmark is only one part of the page. Walking the whole body
  // keeps headings, forms and footer links outside that landmark observable;
  // push() still suppresses repeated navigation/footer text.
  walk(document.body, 0);
  return {content: lines.join(''), total: produced, truncated: truncated, stopped: stopped};
}"""


# 工作区预览域名。页面资源由 bridge 自己从工作区读出并直接喂给浏览器
# （context.route），既不发网络请求也不占用端口，所以即使禁止 file:// 或
# 容器里端口被占用，仍然可以预览交付的 HTML。
# 路由必须挂在 context 上：page.route 只覆盖装它的那个标签页，之后新建的标签页
# 会退回真实 DNS 解析，对不存在的域名报 ERR_NAME_NOT_RESOLVED。
PREVIEW_HOST = "wunder.preview"


def is_preview_url(url):
    """True for `http://wunder.preview/...`, the workspace preview origin."""
    try:
        return (urlparse(str(url)).hostname or "").strip().lower() == PREVIEW_HOST
    except Exception:
        return False


def has_url_scheme(url):
    """True when the caller already named a scheme, e.g. https:// or about:.

    `urlparse` reads `localhost:3000` as scheme `localhost`, so only a known
    scheme counts: everything else is treated as a missing scheme and gets an
    actionable error instead of a driver-level one.
    """
    text = str(url or "").strip()
    if not text:
        return False
    if "://" in text:
        return bool(text.split("://", 1)[0])
    try:
        scheme = (urlparse(text).scheme or "").lower()
    except Exception:
        return False
    return scheme in (
        "about",
        "data",
        "blob",
        "file",
        "mailto",
        "javascript",
        "chrome",
        "view-source",
    )


def missing_scheme_message(url):
    """Actionable text for a `url` that never named a scheme."""
    return (
        "navigate needs an absolute URL such as https://example.com; to open a "
        "workspace page pass path='<workspace-relative file>' instead of url "
        "(got: %s)" % url
    )

# Console ring per tab: enough to see the first error and its follow-ups, small
# enough that a page stuck in a render loop cannot grow the bridge's memory.
CONSOLE_LIMIT = 200
CONSOLE_TEXT_LIMIT = 400
NETWORK_LIMIT = 200
NETWORK_URL_LIMIT = 500
# 一次动作里最多记录几个对话框事件；超出的对话框仍会被处理，只是不再回报。
DIALOG_EVENT_LIMIT = 8
# 回读与随动作附带的数量上限：够定位第一个报错，又不会把上下文灌满。
CONSOLE_REPORT_LIMIT = 40
CONSOLE_SAMPLE_LIMIT = 5
# 一次滚轮/拖拽的最大幅度，避免单个调用把页面推到不可预期的地方。
WHEEL_MAX_DELTA = 20000
POINTER_MAX_STEPS = 60


class Policy:
    """URL policy mirrored from the Rust runtime and applied inside the browser."""
    def __init__(self, args):
        self.allow_private_network = bool(args.allow_private_network)
        self.allow_file_scheme = not bool(args.deny_file_scheme)
        self.allow_hosts = {
            str(item).strip().lower() for item in (args.allow_host or []) if str(item).strip()
        }
        # Interception is installed only when the policy can actually refuse a
        # request: with private network access allowed there is nothing left to
        # gate at the network layer (scheme and file:// checks stay at the entry),
        # so the local workbench keeps page loads at full speed.
        self.restrictive = not self.allow_private_network
        self._dns_cache = OrderedDict()

    @staticmethod
    def _ip_private(raw):
        try:
            ip = ipaddress.ip_address(raw)
        except ValueError:
            return False
        if ip.version == 6 and ip.ipv4_mapped is not None:
            ip = ip.ipv4_mapped
        return bool(
            ip.is_private
            or ip.is_loopback
            or ip.is_link_local
            or ip.is_unspecified
            or ip.is_reserved
            or ip.is_multicast
        )

    def _dns_reaches_private(self, host):
        if host in self._dns_cache:
            self._dns_cache.move_to_end(host)
            return self._dns_cache[host]
        try:
            infos = socket.getaddrinfo(host, None)
        except Exception:
            private = False
        else:
            private = any(self._ip_private(item[4][0]) for item in infos)
        while len(self._dns_cache) >= 256:
            self._dns_cache.popitem(last=False)
        self._dns_cache[host] = private
        return private

    @staticmethod
    def _numeric_alias(host):
        """Collapse inet_aton-style hostnames (2130706433, 127.1, 0x7f.0.0.1).

        Chromium accepts these and packs them into an IPv4 address, so a bare
        literal test would let them alias a private host straight through.
        """
        if "_" in host or not re.fullmatch(r"[0-9a-fA-Fx.]+", host):
            return None
        parts = host.split(".")
        if not 1 <= len(parts) <= 4 or any(not part or part == "." for part in parts):
            return None
        try:
            chunks = [Policy._parse_part(part) for part in parts]
        except ValueError:
            return None
        if any(chunk is None for chunk in chunks):
            return None
        trailing_limit = 256 ** (5 - len(chunks))
        if any(
            chunk < 0 or chunk >= (trailing_limit if index == len(chunks) - 1 else 256)
            for index, chunk in enumerate(chunks)
        ):
            return None
        packed = chunks[-1]
        for index, chunk in enumerate(chunks[:-1]):
            # The first part is the most significant byte, counted down from 24.
            packed |= chunk << (8 * (3 - index))
        return ".".join(str((packed >> shift) & 0xFF) for shift in (24, 16, 8, 0))

    @staticmethod
    def _parse_part(part):
        """inet_aton number: 0x.. is hex, leading 0 is octal, else decimal."""
        lowered = part.lower()
        if lowered.startswith("0x"):
            if len(lowered) == 2:
                return None
            return int(lowered, 16)
        if lowered.startswith("0") and len(lowered) > 1:
            if any(char not in "01234567" for char in lowered[1:]):
                return None
            return int(lowered, 8)
        if not lowered.isdigit():
            return None
        return int(lowered, 10)

    def check(self, url):
        """Return (allowed, reason) for anything the browser is about to request."""
        try:
            parsed = urlparse(str(url))
        except Exception:
            return False, "unparseable URL"
        scheme = (parsed.scheme or "").lower()
        if scheme in ("", "about", "data", "blob"):
            return True, ""
        if scheme == "file":
            if self.allow_file_scheme:
                return True, ""
            return False, "file:// URLs are disabled"
        if scheme not in ("http", "https"):
            return False, "only http/https URLs are supported (got %s)" % scheme
        # 预览域名只由 context.route 应答工作区里的文件，从不发网络请求，所以
        # 不受私网与域名策略约束。
        if is_preview_url(url):
            return True, ""
        if self.allow_private_network:
            return True, ""
        host = (parsed.hostname or "").strip().lower().strip("[]")
        if not host:
            return True, ""
        if host in self.allow_hosts:
            return True, ""
        if (
            host in ("localhost", "host.docker.internal", "gateway.docker.internal")
            or host.endswith(".localhost")
            or host.endswith(".local")
            or host.endswith(".internal")
        ):
            return False, "private-network host '%s'" % host
        if self._ip_private(host):
            return False, "private-network address '%s'" % host
        alias = self._numeric_alias(host)
        if alias is not None and self._ip_private(alias):
            return False, "private-network address '%s' (%s)" % (host, alias)
        # Anything that is not already a private literal is resolved: decimal,
        # octal and short-form hostnames all alias private addresses once the
        # stub resolver sees them, so a numeric literal cannot skip this check.
        if self._dns_reaches_private(host):
            return False, "host '%s' resolves to a private address" % host
        return True, ""


NET_ERROR_RE = re.compile(r"net::(ERR_[A-Z0-9_]+)")

# `net::ERR_*` codes that name a broken or refused transport: the same URL will
# fail again until the network changes, but a different host may still work.
RETRYABLE_NET_ERRORS = frozenset(
    {
        "ERR_CONNECTION_CLOSED",
        "ERR_CONNECTION_REFUSED",
        "ERR_CONNECTION_RESET",
        "ERR_CONNECTION_TIMED_OUT",
        "ERR_CONNECTION_ABORTED",
        "ERR_CONNECTION_FAILED",
        "ERR_NETWORK_CHANGED",
        "ERR_INTERNET_DISCONNECTED",
        "ERR_TIMED_OUT",
        "ERR_EMPTY_RESPONSE",
        "ERR_ADDRESS_UNREACHABLE",
    }
)


def failure_details(exc, url=None, phase="navigation", public_message=None):
    """Structured, input-safe companion to a Playwright error message."""
    raw_message = str(exc)
    message = public_message if public_message is not None else raw_message
    match = NET_ERROR_RE.search(raw_message)
    net_error = match.group(1) if match else None
    host = None
    try:
        host = urlparse(url).hostname if url else None
    except Exception:
        host = None
    timed_out = "Timeout" in raw_message or "timeout" in raw_message
    if phase != "navigation":
        code = "TOOL_BROWSER_TIMEOUT" if timed_out else "TOOL_BROWSER_COMMAND_FAILED"
        retryable = False
        hint = (
            "The element was not found or did not become actionable. Call observe_refs again, "
            "verify the selector and current tab, then retry with an explicit timeout_ms if needed."
            if phase == "interaction"
            else "Inspect the current page and correct the browser command before retrying."
        )
    else:
        if net_error == "ERR_NAME_NOT_RESOLVED":
            code = "TOOL_BROWSER_DNS_FAILED"
        elif net_error in RETRYABLE_NET_ERRORS:
            code = "TOOL_BROWSER_CONNECTION_FAILED"
        elif net_error:
            code = "TOOL_BROWSER_NAVIGATION_FAILED"
        elif timed_out:
            code = "TOOL_BROWSER_TIMEOUT"
        else:
            code = "TOOL_BROWSER_NAVIGATION_FAILED"
        retryable = code in ("TOOL_BROWSER_CONNECTION_FAILED", "TOOL_BROWSER_TIMEOUT")
        hint = (
            "Retry once, then reach the same resource another way (an API endpoint, or web_fetch)."
            if retryable
            else "The address itself is the problem; pick a different URL or host."
        )
    details = {
        "phase": phase,
        "code": code,
        "retryable": retryable,
        "failure_summary": compact_error(message),
        "next_step_hint": hint,
    }
    if host:
        details["host"] = host
    if net_error:
        details["net_error"] = net_error
    if retryable:
        details["retry_after_ms"] = 30000
    return details


def validation_failure(message):
    return {
        "success": False,
        "error": str(message),
        "data": {
            "code": "TOOL_BROWSER_INVALID_ARGUMENT",
            "error_code": "BROWSER_INVALID_ARGUMENT",
            "phase": "validation",
            "retryable": False,
            "failure_summary": compact_error(str(message)),
            "next_step_hint": "Correct the browser action arguments; do not repeat the same invalid call.",
        },
    }


def compact_error(message):
    """Drop the Playwright call log: it is operator detail, not model input."""
    head = message.split("Call log:", 1)[0].strip()
    head = head.split("\n", 1)[0].strip()
    return head or message.strip().split("\n", 1)[0].strip()


def _elapsed_ms(since):
    return int((time.monotonic() - since) * 1000)


CDP_PROFILE_PREFIX = "wunder-cdp-profile-"


def _is_gpu_switch(arg):
    """Caller-supplied GPU switches always win over the platform default."""
    return (
        arg.startswith("--disable-gpu")
        or arg.startswith("--use-gl")
        or arg.startswith("--use-angle")
        or arg == "--enable-gpu"
    )


def with_software_gpu_defaults(launch_args, headless):
    """Headless on a host without a display GPU: keep composition on the CPU.

    Chromium's GPU process is then the only place SwiftShader works: it renders
    every frame of an animated page in software and keeps compositing for as
    long as a surface exists. Measured on Chrome 122 and 158 (no /dev/dri): an
    animated three.js page pulls 14+ cores of GPU-process CPU, while the same
    page with --disable-gpu still produces identical pixels and the same frame
    count. So headless browsers on GPU-less Linux hosts opt out of it - the
    WebGL canvas keeps working, the busy software compositor does not.

    An explicit GPU switch from the caller is never overridden, and non-Linux
    hosts keep their default path (this probe only knows /dev/dri).
    """
    if not headless or not sys.platform.startswith("linux"):
        return list(launch_args)
    if any(_is_gpu_switch(arg) for arg in launch_args):
        return list(launch_args)
    if os.path.isdir("/dev/dri"):
        return list(launch_args)
    return list(launch_args) + ["--disable-gpu"]


def build_cdp_command(executable_path, port, profile_dir, headless, extra_args=None):
    """Argv for the CDP fallback browser.

    Older Win7-usable Chromium builds only understand the legacy --headless
    switch, so the --headless=new form is deliberately never emitted here;
    current builds such as the bundled Supermium 150 accept --headless too.
    """
    command = [
        executable_path,
        "--remote-debugging-port=%d" % port,
        "--user-data-dir=%s" % profile_dir,
        "--no-first-run",
        "--no-default-browser-check",
    ]
    if headless:
        command.append("--headless")
    command.extend(extra_args or [])
    return command


def parse_cdp_version_payload(text):
    """webSocketDebuggerUrl from /json/version; None while the endpoint is not up."""
    try:
        payload = json.loads(text)
    except Exception:
        return None
    if not isinstance(payload, dict):
        return None
    return payload.get("webSocketDebuggerUrl") or None


def pick_free_port():
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])
    finally:
        sock.close()


def pin_to_kill_on_close_job(proc):
    """Windows: tie the spawned browser tree to this bridge's lifetime.

    taskkill in _stop_spawned_browser covers the graceful exits, but a bridge
    that is itself force-killed runs no cleanup at all; a KILL_ON_JOB_CLOSE
    job makes the OS reap the browser tree when the bridge process dies and
    its last job handle disappears. Returns the job handle to keep alive, or
    None on any failure (cleanup then relies on taskkill alone).
    """
    if os.name != "nt":
        return None
    try:
        import ctypes
        from ctypes import wintypes

        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000
        JOB_OBJECT_EXTENDED_LIMIT_INFORMATION = 9
        PROCESS_SET_QUOTA_TERMINATE = 0x0100 | 0x0001

        class JOBOBJECT_BASIC_LIMIT_INFORMATION(ctypes.Structure):
            _fields_ = [
                ("PerProcessUserTimeLimit", wintypes.LARGE_INTEGER),
                ("PerJobUserTimeLimit", wintypes.LARGE_INTEGER),
                ("LimitFlags", wintypes.DWORD),
                ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t),
                ("ActiveProcessLimit", wintypes.DWORD),
                ("Affinity", ctypes.c_size_t),
                ("PriorityClass", wintypes.DWORD),
                ("SchedulingClass", wintypes.DWORD),
            ]

        class IO_COUNTERS(ctypes.Structure):
            _fields_ = [
                (name, ctypes.c_ulonglong)
                for name in (
                    "ReadOperationCount",
                    "WriteOperationCount",
                    "OtherOperationCount",
                    "ReadTransferCount",
                    "WriteTransferCount",
                    "OtherTransferCount",
                )
            ]

        class JOBOBJECT_EXTENDED_LIMIT_INFORMATION(ctypes.Structure):
            _fields_ = [
                ("BasicLimitInformation", JOBOBJECT_BASIC_LIMIT_INFORMATION),
                ("IoInfo", IO_COUNTERS),
                ("ProcessMemoryLimit", ctypes.c_size_t),
                ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t),
                ("PeakJobMemoryUsed", ctypes.c_size_t),
            ]

        kernel32 = ctypes.windll.kernel32
        job = kernel32.CreateJobObjectW(None, None)
        if not job:
            return None
        info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if not kernel32.SetInformationJobObject(
            job, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, ctypes.byref(info), ctypes.sizeof(info)
        ):
            kernel32.CloseHandle(job)
            return None
        handle = kernel32.OpenProcess(PROCESS_SET_QUOTA_TERMINATE, False, proc.pid)
        if not handle or not kernel32.AssignProcessToJobObject(job, handle):
            if handle:
                kernel32.CloseHandle(handle)
            kernel32.CloseHandle(job)
            return None
        kernel32.CloseHandle(handle)
        return job
    except Exception:
        return None


def respond(data):
    sys.stdout.write(json.dumps(data, ensure_ascii=False) + "\n")
    sys.stdout.flush()


class BridgeSession:
    def __init__(self, args, policy):
        self.args = args
        self.policy = policy
        self.timeout_ms = max(args.timeout, 1) * 1000
        self.blocked = []
        # A cold start is the dominant cost of the first browser call, so the
        # phases are timed and reported: without them a 50s launch is an
        # undifferentiated "browser is slow" report.
        self.startup_ms = {}
        started = time.monotonic()
        try:
            from playwright.sync_api import sync_playwright
        except Exception:
            respond(
                {
                    "success": False,
                    "error": (
                        "playwright not installed in the active Python runtime. "
                        "Use the bundled supplement/runtime image; do not pip install "
                        "playwright or run playwright install for this deployment."
                    ),
                }
            )
            raise SystemExit(0)
        self.startup_ms["import_ms"] = _elapsed_ms(started)
        mark = time.monotonic()
        self.pw = sync_playwright().start()
        self.startup_ms["driver_ms"] = _elapsed_ms(mark)
        self._launch_args = with_software_gpu_defaults(
            [item for item in args.launch_arg if item], args.headless
        )
        # Launch strategy mirrors deepseek-harness `browser-use`: either launch a
        # managed browser (optionally on a user-supplied channel / executable) or
        # attach to an already-running browser over CDP so existing tabs, logins
        # and the user's own Chromium build are preserved. The "cdp" mode sits
        # between the two: the bridge spawns the probed executable itself with a
        # remote-debugging port, then drives it over CDP — the offline fallback
        # when Playwright's own launch path cannot start the browser.
        self.mode = str(getattr(args, "mode", None) or "launch").strip().lower()
        channel = (getattr(args, "channel", None) or "").strip() or None
        executable_path = (getattr(args, "executable_path", None) or "").strip() or None
        if not executable_path:
            executable_path = os.environ.get("WUNDER_BROWSER_BIN") or None
        attach_endpoint = (getattr(args, "attach_endpoint", None) or "").strip() or None
        self.channel = channel
        self.executable_path = executable_path
        self.attach_endpoint = attach_endpoint
        self._attach_mode = self.mode == "attach" and bool(attach_endpoint)
        self._attached = self._attach_mode
        self._owns_context = True
        self.browser = None
        self.context = None
        self.startup_ms["launch_ms"] = 0
        # 当前正在执行的命令动作与起始时刻；用于识别「命令间隙冒出来的遗留弹框」。
        self.current_action = ""
        self.command_started_at = 0.0
        # 工作区预览目录在重启后保留，重新绑定路由继续生效。
        self.preview_root = None
        self.preview_route_installed = False
        self._context_closed = False
        self.target_counter = 0
        self.active_target_id = None
        self.pages = OrderedDict()
        self.pages_by_key = {}
        self.refs = {}
        self.page_generations = {}
        self.page_identities = {}
        self.page_states = {}
        self.console_logs = {}
        self.network_logs = {}
        self.dialogs = {}
        self.file_choosers = {}
        self.dialog_answers = {}
        self.dialog_events = {}
        self._start_browser()
        self._bind_pages()
        self.startup_ms["total_ms"] = _elapsed_ms(started)

    def _start_browser(self):
        """Launch or attach the browser and create the owned context."""
        mark = time.monotonic()
        if self._attach_mode:
            self.browser = self.pw.chromium.connect_over_cdp(self.attach_endpoint)
            if self.browser.contexts:
                # Reuse the caller's browsing context: keeps tabs and session.
                self.context = self.browser.contexts[0]
                self._owns_context = False
            else:
                self.context = self._new_context(self.args)
                self._owns_context = True
        elif self.mode == "cdp":
            if not self.executable_path:
                raise RuntimeError(
                    "cdp mode requires --executable-path pointing at a local browser executable"
                )
            self.browser = self._launch_via_cdp(self.args, self._launch_args)
            try:
                # A fresh context keeps the UA override and viewport identical
                # to the managed launch path; the spawned default tab is unused.
                self.context = self._new_context(self.args)
            except Exception:
                self._stop_spawned_browser()
                raise
            self._owns_context = True
            # Driven over CDP, so close() must not browser.close() the
            # connection away; the spawned process tree is stopped explicitly.
            self._attached = True
        else:
            launch_kwargs = {
                "headless": self.args.headless,
                "args": self._launch_args or None,
            }
            if self.channel:
                launch_kwargs["channel"] = self.channel
            if self.executable_path:
                launch_kwargs["executable_path"] = self.executable_path
            self.browser = self.pw.chromium.launch(**launch_kwargs)
            self.context = self._new_context(self.args)
            self._owns_context = True
        self.startup_ms["launch_ms"] = _elapsed_ms(mark)

    def _bind_pages(self):
        """Create per-tab state for a freshly launched browser context."""
        self.pages = OrderedDict()
        self.pages_by_key = {}
        self.refs = {}
        self.page_generations = {}
        self.page_identities = {}
        self.page_states = {}
        # Per-tab console ring plus the workspace directory a preview URL maps
        # to. Both are bounded and tab-scoped, so a closed tab releases them.
        self.console_logs = {}
        self.network_logs = {}
        self.dialogs = {}
        self.file_choosers = {}
        # 预置的对话框应答：模型先 arm、再触发打开对话框的动作。页面用
        # confirm()/prompt() 同步阻塞渲染线程，点击要等对话框被处理才返回，
        # 所以「事后补答」只会把整条命令拖到超时。
        self.dialog_answers = {}
        self.dialog_events = {}
        self.active_target_id = None
        self._context_closed = False
        # Cursor signatures bind a window to this one browser process. A
        # restarted browser cannot promise the same DOM, so callers must
        # observe the page again.
        self._page_cursor_secret = os.urandom(32)
        self.preview_route_installed = False
        try:
            self.context.on("close", lambda *_: setattr(self, "_context_closed", True))
        except Exception:
            pass
        try:
            if self.policy.restrictive:
                # Interception costs a round trip per request, so it is only
                # installed when the policy can actually refuse something.
                self.context.route("**/*", self._handle_route)
        except Exception:
            pass
        if self.preview_root:
            self._install_preview(None, self.preview_root)
        for page in list(self.context.pages):
            self._register(page)
        if not self.pages:
            self._new_page()
        else:
            self.active_target_id = next(iter(self.pages))

    def _browser_is_alive(self):
        try:
            browser = getattr(self, "browser", None)
            if browser is None or not browser.is_connected():
                return False
            return not getattr(self, "_context_closed", False)
        except Exception:
            return False

    def _restart_browser(self):
        """Relaunch the browser after it exited or its context closed."""
        old_browser = getattr(self, "browser", None)
        if old_browser is not None and not getattr(self, "_attached", False):
            try:
                old_browser.close()
            except Exception:
                pass
        try:
            self._stop_spawned_browser()
        except Exception:
            pass
        self._start_browser()
        self._bind_pages()

    def _new_context(self, args):
        options = {
            "viewport": {"width": args.width, "height": args.height},
            "accept_downloads": True,
        }
        user_agent = self._launch_user_agent()
        if user_agent:
            options["user_agent"] = user_agent
        return self.browser.new_context(**options)

    def _launch_via_cdp(self, args, launch_args):
        port = int(getattr(args, "cdp_port", 0) or 0)
        if port <= 0:
            port = pick_free_port()
        profile_dir = tempfile.mkdtemp(prefix=CDP_PROFILE_PREFIX)
        command = build_cdp_command(
            self.executable_path, port, profile_dir, args.headless, launch_args
        )
        popen_kwargs = {
            "stdin": subprocess.DEVNULL,
            "stdout": subprocess.DEVNULL,
            "stderr": subprocess.DEVNULL,
        }
        if os.name != "nt":
            # Own process group so the cleanup can signal the whole tree.
            popen_kwargs["start_new_session"] = True
        try:
            proc = subprocess.Popen(command, **popen_kwargs)
        except Exception:
            shutil.rmtree(profile_dir, ignore_errors=True)
            raise
        self._spawned_browser = proc
        self._spawned_profile = profile_dir
        self._spawned_job = pin_to_kill_on_close_job(proc)
        try:
            self._wait_cdp_ready(proc, port)
            return self.pw.chromium.connect_over_cdp("http://127.0.0.1:%d" % port)
        except Exception:
            self._stop_spawned_browser()
            raise

    def _wait_cdp_ready(self, proc, port):
        deadline = time.monotonic() + self.timeout_ms / 1000.0
        url = "http://127.0.0.1:%d/json/version" % port
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                raise RuntimeError(
                    "browser exited during CDP startup (exit code %s)" % proc.returncode
                )
            try:
                with urllib.request.urlopen(url, timeout=1) as response:
                    if parse_cdp_version_payload(response.read().decode("utf-8", "replace")):
                        return
            except Exception:
                pass
            time.sleep(0.1)
        raise RuntimeError(
            "browser CDP endpoint did not become ready within %ds" % (self.timeout_ms // 1000)
        )

    def _stop_spawned_browser(self):
        proc = getattr(self, "_spawned_browser", None)
        self._spawned_browser = None
        job = getattr(self, "_spawned_job", None)
        self._spawned_job = None
        profile_dir = getattr(self, "_spawned_profile", None)
        self._spawned_profile = None
        if proc is not None and proc.poll() is None:
            try:
                if os.name == "nt":
                    # /T takes the whole tree: renderer children would outlive
                    # a killed main process.
                    subprocess.run(
                        ["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                        timeout=15,
                    )
                else:
                    import signal

                    os.killpg(proc.pid, signal.SIGTERM)
                    try:
                        proc.wait(timeout=5)
                    except Exception:
                        os.killpg(proc.pid, signal.SIGKILL)
            except Exception:
                try:
                    proc.kill()
                except Exception:
                    pass
        if job:
            # Closing a KILL_ON_JOB_CLOSE handle reaps whatever survived above.
            try:
                import ctypes

                ctypes.windll.kernel32.CloseHandle(job)
            except Exception:
                pass
        if profile_dir:
            shutil.rmtree(profile_dir, ignore_errors=True)

    def _launch_user_agent(self):
        # The UA must name the browser actually being driven (an older bundled
        # Chromium or a system Edge/Chrome), not a hardcoded build. Without a
        # version, leave the browser's own default UA untouched.
        try:
            version = (self.browser.version or "").strip()
        except Exception:
            return None
        if not version:
            return None
        return (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
            "(KHTML, like Gecko) Chrome/%s Safari/537.36" % version
        )

    def _handle_route(self, route, request):
        # 预览请求由工作区处理器从磁盘应答：交给网络就是一次注定失败的 DNS
        # 解析，所以这里只把请求交还给下一个（预览）处理器。
        if is_preview_url(request.url):
            try:
                route.fallback()
            except Exception:
                pass
            return
        allowed, reason = self.policy.check(request.url)
        if allowed:
            try:
                route.continue_()
            except Exception:
                pass
            return
        self.blocked.append(reason)
        try:
            route.fulfill(
                status=403,
                content_type="text/plain; charset=utf-8",
                body="Blocked by wunder browser URL policy: %s\n" % reason,
            )
        except Exception:
            try:
                route.abort("blockedbyclient")
            except Exception:
                pass

    def _register(self, page):
        self.target_counter += 1
        target_id = "tab-%d" % self.target_counter
        try:
            page.set_default_timeout(self.timeout_ms)
            page.set_default_navigation_timeout(self.timeout_ms)
        except Exception:
            pass
        self.pages[target_id] = page
        self.pages_by_key[id(page)] = target_id
        self.refs[target_id] = {}
        self.page_generations[target_id] = 0
        self.page_identities[target_id] = None
        self.console_logs[target_id] = deque(maxlen=CONSOLE_LIMIT)
        self.network_logs[target_id] = deque(maxlen=NETWORK_LIMIT)
        self.dialogs[target_id] = None
        self.file_choosers[target_id] = None
        self.dialog_answers[target_id] = None
        self.dialog_events[target_id] = deque(maxlen=DIALOG_EVENT_LIMIT)
        self._watch_console(target_id, page)
        self._watch_events(target_id, page)
        if self.preview_root:
            self._install_preview(page, self.preview_root)
        if self.active_target_id is None:
            self.active_target_id = target_id
        return target_id, page

    def _watch_console(self, target_id, page):
        """Record console output and uncaught page errors for this tab.

        A rendering bug shows up as a console error long before it shows up as a
        readable difference in a screenshot, so the model needs both from the
        same call instead of guessing from pixels alone.
        """
        buffer = self.console_logs.get(target_id)

        def record(entry):
            current = self.console_logs.get(target_id)
            if current is not None:
                current.append(entry)

        def on_console(message):
            try:
                entry = {
                    "type": str(message.type or "log"),
                    "text": _short(message.text or "", CONSOLE_TEXT_LIMIT),
                }
                location = getattr(message, "location", None) or {}
                line = location.get("lineNumber")
                column = location.get("columnNumber")
                if isinstance(line, int):
                    entry["line"] = line + 1
                    if isinstance(column, int):
                        entry["column"] = column + 1
                source = str(location.get("url") or "")
                if source and not source.startswith("http://%s/" % PREVIEW_HOST):
                    entry["source"] = source.rsplit("/", 1)[-1][:80]
            except Exception:
                return
            record(entry)

        def on_page_error(error):
            try:
                entry = {"type": "pageerror", "text": _short(str(error), CONSOLE_TEXT_LIMIT)}
            except Exception:
                return
            record(entry)

        try:
            page.on("console", on_console)
            page.on("pageerror", on_page_error)
        except Exception:
            # A page that cannot take listeners simply reports no console.
            if buffer is not None:
                buffer.append({"type": "info", "text": "console capture unavailable"})

    def _watch_events(self, target_id, page):
        """Record network activity, pending file choosers and page dialogs.

        A dialog blocks the renderer, so it is answered in place: accepted when
        the caller pre-armed an answer, dismissed otherwise. Both cases are
        reported back with the action result.
        """

        def record_network(entry):
            current = self.network_logs.get(target_id)
            if current is not None:
                current.append(entry)

        def on_request(request):
            try:
                record_network(
                    {
                        "event": "request",
                        "method": request.method,
                        "url": _short(request.url, NETWORK_URL_LIMIT),
                        "resource_type": request.resource_type,
                    }
                )
            except Exception:
                return

        def on_response(response):
            try:
                record_network(
                    {
                        "event": "response",
                        "status": response.status,
                        "url": _short(response.url, NETWORK_URL_LIMIT),
                        "resource_type": response.request.resource_type,
                    }
                )
            except Exception:
                return

        def on_failed(request):
            try:
                failure = request.failure
                record_network(
                    {
                        "event": "failed",
                        "url": _short(request.url, NETWORK_URL_LIMIT),
                        "error": _short(str(failure or "request failed"), 200),
                    }
                )
            except Exception:
                return

        def on_dialog(dialog):
            # 事件回调跑在 Playwright 自己的派发线程上，可能跨越命令边界：
            # 以「回调开始时刻」判断归属，早于当前命令的一律不记。
            started_at = time.monotonic()
            # arm 期间不发请求，此时冒出来的只可能是上一条命令遗留的
            # beforeunload 重试；直接关掉，既不污染结果，也不会把刚装好的
            # 应答提前消耗掉。
            if self.current_action == "dialog":
                try:
                    dialog.dismiss()
                except Exception:
                    pass
                return
            # 对话框必须在这里就地处理：渲染线程正被同步 JS 阻塞，任何
            # 等待模型补充指令的做法都会让当前动作一直挂到超时。
            record = {
                "type": str(getattr(dialog, "type", "") or "dialog"),
                "message": _short(str(getattr(dialog, "message", "") or ""), 400),
            }
            answer = self.dialog_answers.get(target_id)
            self.dialog_answers[target_id] = None
            record["armed"] = answer is not None
            if answer is None:
                accepted = False
            else:
                accepted = bool(answer.get("accept", True))
            try:
                if accepted:
                    if record["type"].lower() == "prompt":
                        dialog.accept(
                            ""
                            if answer.get("prompt_text") is None
                            else str(answer["prompt_text"])
                        )
                    else:
                        dialog.accept()
                    record["handled"] = "accepted"
                else:
                    dialog.dismiss()
                    record["handled"] = "dismissed"
            except Exception:
                # 处理失败就留作待处理，交给 dialog 动作兜底。
                self.dialogs[target_id] = dialog
                record["handled"] = "pending"
            events = self.dialog_events.get(target_id)
            if events is not None and started_at >= self.command_started_at:
                events.append(record)

        def on_file_chooser(chooser):
            self.file_choosers[target_id] = chooser

        try:
            page.on("request", on_request)
            page.on("response", on_response)
            page.on("requestfailed", on_failed)
            page.on("dialog", on_dialog)
            page.on("filechooser", on_file_chooser)
        except Exception:
            # Older bridges simply expose no network/dialog events.
            pass

    def _serve_preview(self, route, request):
        """Answer one `wunder.preview` request from the workspace root."""
        root = self.preview_root
        if not root:
            try:
                route.fulfill(
                    status=503,
                    content_type="text/plain; charset=utf-8",
                    body="Preview root is not configured\n",
                )
            except Exception:
                pass
            return
        try:
            parsed = urlparse(request.url)
            relative = unquote(parsed.path or "/").lstrip("/")
            target = os.path.realpath(os.path.join(root, relative))
            inside = target == root or target.startswith(root + os.sep)
            if not inside:
                route.fulfill(
                    status=403,
                    content_type="text/plain; charset=utf-8",
                    body="Blocked: path escapes the workspace\n",
                )
                return
            if os.path.isdir(target):
                target = os.path.join(target, "index.html")
            if not os.path.isfile(target):
                route.fulfill(
                    status=404,
                    content_type="text/plain; charset=utf-8",
                    body="Not found in workspace: %s\n" % relative,
                )
                return
            content_type = mimetypes.guess_type(target)[0] or "application/octet-stream"
            if content_type.startswith("text/") or content_type in (
                "application/javascript",
                "application/json",
            ):
                content_type += "; charset=utf-8"
            with open(target, "rb") as handle:
                body = handle.read()
        except Exception as exc:
            try:
                route.fulfill(
                    status=500,
                    content_type="text/plain; charset=utf-8",
                    body="Preview failed: %s\n" % type(exc).__name__,
                )
            except Exception:
                pass
            return
        try:
            route.fulfill(
                status=200,
                content_type=content_type,
                headers={"cache-control": "no-store"},
                body=body,
            )
        except Exception:
            pass

    def _install_preview(self, page, root):
        """Serve the workspace over `http://wunder.preview/` for every tab.

        Self-contained HTML still needs an origin to run in: a hand-started
        HTTP server collides with other workspaces in a shared container, and
        file:// lacks a stable origin for relative resources. Fulfilling the
        request from the workspace keeps preview deterministic and port-free.

        The route is installed on the context, not on one page: a page-scoped
        route only covers the tab that installed it, so a tab opened later
        (tabs_new or a popup) fell back to a real DNS lookup for a host that
        does not exist and reported ERR_NAME_NOT_RESOLVED. Context routes are
        inherited by current and future pages, and the handler reads the root
        at request time, so switching workspaces needs no reinstall.
        """
        resolved = os.path.realpath(str(root))
        self.preview_root = resolved
        if self.preview_route_installed:
            return
        handler = self._serve_preview
        try:
            self.context.route("http://%s/**" % PREVIEW_HOST, handler)
            self.preview_route_installed = True
        except Exception:
            # Rare driver/context without routing support: fall back to a page
            # route so the current tab still previews, and retry the
            # context-level install on the next call.
            try:
                if page is not None:
                    page.route("http://%s/**" % PREVIEW_HOST, handler)
            except Exception:
                pass

    def _preview_url(self, root, relative):
        """Remember the workspace root and turn a relative path into a URL."""
        self.preview_root = os.path.realpath(str(root))
        cleaned = str(relative or "").replace("\\", "/")
        if not cleaned.strip():
            raise ValueError("Browser preview needs a workspace-relative path")
        if cleaned.startswith("/") or any(part == ".." for part in cleaned.split("/")):
            raise ValueError("Browser preview path must stay inside the workspace")
        return "http://%s/%s" % (PREVIEW_HOST, quote(cleaned, safe="/"))

    def _sync_pages(self):
        """Reconcile the tab table with the context's live pages.

        Popups are adopted here rather than from the `page` event: a popup can
        emit more than one event before its first navigation commits, and an
        event-driven table fills up with handles that point at nothing.
        """
        try:
            live = list(self.context.pages)
        except Exception:
            # A dead browser must surface as an error so handle() can relaunch
            # it instead of reporting an empty tab list.
            if not self._browser_is_alive():
                raise
            return
        limit = max(int(self.args.max_tabs), 1)
        live_ids = set()
        for page in live:
            key = id(page)
            live_ids.add(key)
            if key in self.pages_by_key:
                continue
            if len(self.pages) >= limit:
                try:
                    page.close()
                except Exception:
                    pass
                continue
            self._register(page)
        for key, target_id in list(self.pages_by_key.items()):
            if key not in live_ids:
                self.pages_by_key.pop(key, None)
                self.pages.pop(target_id, None)
                self.refs.pop(target_id, None)
                self.page_generations.pop(target_id, None)
                self.page_identities.pop(target_id, None)
                self.page_states.pop(target_id, None)
                self.console_logs.pop(target_id, None)
        if self.active_target_id not in self.pages:
            self.active_target_id = next(iter(self.pages), None)

    def close(self):
        # Never tear down a browser we merely attached to; only drop the context
        # we created ourselves, then stop the driver.
        if getattr(self, "_owns_context", True):
            try:
                self.context.close()
            except Exception:
                pass
        if not getattr(self, "_attached", False):
            try:
                self.browser.close()
            except Exception:
                pass
        try:
            self.pw.stop()
        except Exception:
            pass
        self._stop_spawned_browser()

    def _attach_dialog_notice(self, result):
        """把本命令期间出现的对话框写回结果。

        弹框会阻塞渲染线程，模型看不到就会以为点击/输入没生效。这里把
        「弹了什么、怎么处理了」直接附在结果文本上；默认丢弃时再补一句
        下一句该怎么写，避免模型反复重试同一个动作。失败结果同样要带上：
        被丢弃的 beforeunload 会让导航直接 ERR_ABORTED，不解释清楚模型只会
        原样重试。
        """
        if not isinstance(result, dict):
            return result
        data = result.get("data")
        if not isinstance(data, dict):
            if result.get("success"):
                return result
            data = {}
            result["data"] = data
        target_id = data.get("target_id") or self.active_target_id
        events = self.dialog_events.get(target_id) if isinstance(target_id, str) else None
        if not events:
            return result
        records = list(events)
        events.clear()
        data["dialogs"] = records
        # 浏览器每次尝试导航都会重新弹一次 beforeunload，同一批里重复的
        # 完全相同的记录合并成一条，避免 5 条一样的告警灌满上下文。
        grouped = []
        for record in records:
            key = (
                record.get("type"),
                record.get("message"),
                record.get("handled"),
                record.get("armed"),
            )
            for entry in grouped:
                if entry[0] == key:
                    entry[1] += 1
                    break
            else:
                grouped.append([key, 1])
        parts = []
        dropped = False
        for (kind, message, handled, armed), count in grouped:
            label = '%s dialog "%s"' % (kind, message) if message else "%s dialog" % kind
            if count > 1:
                label += " (x%d)" % count
            if handled == "accepted":
                parts.append("%s was accepted." % label)
            elif handled == "dismissed":
                parts.append("%s was dismissed." % label)
                # beforeunload 的丢弃意味着"留在原页"，失败信息里已经解释过
                # 一次；成功结果再补"记得先 arm"只会和实际情况打架。
                dropped = dropped or (not armed and kind != "beforeunload")
            else:
                parts.append("%s is still open; call action=dialog to answer it." % label)
        notice = " ".join(parts)
        if dropped:
            notice += (
                " Page dialogs are dismissed unless pre-answered: call action=dialog"
                " with accept=true (plus prompt_text for prompts) before the action"
                " that opens one."
            )
        data["notice"] = notice
        if not result.get("success"):
            error = str(result.get("error") or "").strip()
            if (
                "ERR_ABORTED" in error
                and any(kind == "beforeunload" and handled == "dismissed"
                        for (kind, _msg, handled, _armed), _count in grouped)
            ):
                notice = (
                    "Navigation cancelled: the page's beforeunload dialog was dismissed"
                    " (unsaved changes). Call action=dialog with accept=true, then navigate"
                    " again."
                )
                data["notice"] = notice
            if notice:
                result["error"] = ("%s %s" % (error, notice)).strip()
        return result

    def handle(self, raw):
        action = str(raw.get("action", "")).strip().lower()
        self.current_action = action
        self.command_started_at = time.monotonic()
        # 上一条命令收尾后浏览器仍可能补发 beforeunload（每次重试导航都会再弹
        # 一次），它们属于上一条命令，清掉以免混进这一条的结果里。
        for events in self.dialog_events.values():
            events.clear()
        restarted = False
        if not self._browser_is_alive():
            try:
                self._restart_browser()
                restarted = True
            except Exception as exc:
                return {
                    "success": False,
                    "error": "Browser session had closed and could not restart: %s" % exc,
                    "data": {
                        "session_restarted": False,
                        "code": "TOOL_BROWSER_CLOSED",
                    },
                }
        result = self._execute_handle(raw)
        # The browser can also die between the check above and the command
        # itself. Retrying once after a relaunch is safe: the command never
        # reached a live page.
        if (
            not restarted
            and not result.get("success")
            and self._is_closed_browser_result(result)
            and not self._browser_is_alive()
        ):
            try:
                self._restart_browser()
                restarted = True
                result = self._execute_handle(raw)
            except Exception as exc:
                result = {
                    "success": False,
                    "error": "Browser session closed and could not restart: %s" % exc,
                    "data": {
                        "session_restarted": False,
                        "code": "TOOL_BROWSER_CLOSED",
                    },
                }
        if restarted and result.get("success"):
            data = result.setdefault("data", {})
            if isinstance(data, dict):
                data["session_restarted"] = True
                notice = (
                    "The browser had closed and was restarted automatically; "
                    "previous tabs and page state were lost."
                )
                existing = data.get("notice")
                data["notice"] = (
                    ("%s %s" % (existing, notice)).strip() if existing else notice
                )
        if raw.get("include_snapshot") and result.get("success"):
            data = result.setdefault("data", {})
            try:
                snapshot = self.snapshot(
                    target_id=data.get("target_id") or raw.get("target_id"),
                    max_chars=char_budget(raw.get("max_chars")),
                    ready_timeout_ms=raw.get("snapshot_timeout_ms"),
                )["data"]
                for key in ("snapshot", "truncated", "target_id", "url", "title", "page_generation"):
                    data[key] = snapshot[key]
                if snapshot.get("blocked"):
                    data.setdefault("blocked", []).extend(snapshot["blocked"])
                # The observation can finish after a SPA redirect. Keep the
                # identity and tab list from that observation, not the action.
                data["tabs"] = snapshot["tabs"]
                page, _ = self._resolve_page(snapshot["target_id"])
                verdict = self._final_url_verdict(page)
                if verdict is not None:
                    return self._attach_dialog_notice(verdict)
            except Exception as exc:
                # The action has already succeeded: a failed observation must
                # not invite repeating a submitted form.
                data["snapshot_error"] = "Snapshot unavailable (%s)" % type(exc).__name__
        result = self._attach_dialog_notice(result)
        # 预置应答只对紧随其后的那条命令生效：页面没弹框就作废，免得几轮
        # 之后一个无关的对话框被悄悄确认掉。
        action = str(raw.get("action", "")).strip().lower()
        if action != "dialog":
            for key in list(self.dialog_answers):
                self.dialog_answers[key] = None
        return result

    @staticmethod
    def _is_closed_browser_result(result):
        if not isinstance(result, dict) or result.get("success"):
            return False
        text = str(result.get("error") or "")
        return any(
            marker in text
            for marker in (
                "Target page, context or browser has been closed",
                "Target closed",
                "Browser has been closed",
                "browser has been closed",
                "has been closed",
                "Connection closed",
                "browser has disconnected",
            )
        )

    def _execute_handle(self, raw):
        try:
            return self._handle(raw)
        except ValueError as exc:
            return validation_failure(exc)
        except Exception as exc:
            action = str(raw.get("action", "")).strip().lower()
            request = raw.get("request") if isinstance(raw.get("request"), dict) else raw
            kind = str(request.get("kind", "")).strip().lower()
            operation = kind or action
            phase = (
                "navigation"
                if operation in ("navigate", "open", "open_tab", "back")
                else "interaction"
                if operation in ("click", "type", "fill", "press", "hover", "select", "drag", "scroll", "wait")
                else "command"
            )
            public_message = (
                "Browser input failed (%s)" % type(exc).__name__
                if operation in ("type", "fill")
                else str(exc)
            )
            return {
                "success": False,
                "error": public_message,
                "data": failure_details(
                    exc,
                    request.get("url") or raw.get("url"),
                    phase=phase,
                    public_message=public_message,
                ),
            }

    def _handle(self, raw):
        self._sync_pages()
        action = str(raw.get("action", "")).strip().lower()
        if action in ("start", "status"):
            return self.status()
        if action in ("tabs", "list_tabs"):
            return self.list_tabs()
        if action in ("open", "open_tab"):
            return self.open_tab(
                raw.get("url"),
                raw.get("timeout_ms"),
                preview_root=raw.get("preview_root"),
                preview_path=raw.get("preview_path"),
            )
        if action in ("focus", "focus_tab"):
            return self.focus_tab(raw.get("target_id"), raw.get("index"))
        if action in ("close", "close_tab"):
            if raw.get("target_id") or raw.get("index") is not None:
                return self.close_tab(raw.get("target_id"), raw.get("index"))
            return {"success": True, "data": {"status": "closing"}}
        if action == "navigate":
            return self.navigate(
                raw.get("url"),
                raw.get("target_id"),
                raw.get("timeout_ms"),
                preview_root=raw.get("preview_root"),
                preview_path=raw.get("preview_path"),
            )
        if action == "snapshot":
            return self.snapshot(
                target_id=raw.get("target_id"),
                fmt=raw.get("format") or "role",
                interactive=bool(raw.get("interactive", True)),
                compact=bool(raw.get("compact", True)),
                max_chars=char_budget(raw.get("max_chars")),
                ready_timeout_ms=raw.get("snapshot_timeout_ms"),
            )
        if action == "act":
            return self.act(raw.get("request") or {}, raw.get("target_id"))
        if action in ("click", "type", "press", "hover", "wait"):
            request = dict(raw)
            request["kind"] = action
            return self.act(request, raw.get("target_id"))
        if action == "resize":
            return self.resize(
                raw.get("width"),
                raw.get("height"),
                target_id=raw.get("target_id"),
            )
        if action == "file_upload":
            return self.file_upload(
                raw.get("files"),
                target_id=raw.get("target_id"),
                ref=raw.get("ref"),
                selector=raw.get("selector"),
                timeout_ms=raw.get("timeout_ms"),
            )
        if action == "dialog":
            return self.handle_dialog(
                accept=raw.get("accept", True),
                prompt_text=raw.get("prompt_text"),
                target_id=raw.get("target_id"),
            )
        if action == "network":
            return self.read_network(
                target_id=raw.get("target_id"),
                clear=bool(raw.get("clear", False)),
            )
        if action == "screenshot":
            return self.screenshot(
                target_id=raw.get("target_id"),
                full_page=bool(raw.get("full_page", False)),
            )
        if action in ("read_page", "readpage", "read"):
            return self.read_page(
                target_id=raw.get("target_id"),
                max_chars=char_budget(raw.get("max_chars")),
                cursor=raw.get("cursor"),
            )
        return {"success": False, "error": "Unknown action: %s" % action}

    def resize(self, width, height, target_id=None):
        try:
            width = int(width)
            height = int(height)
        except (TypeError, ValueError):
            return {"success": False, "error": "resize requires integer width and height"}
        if not (240 <= width <= 3840 and 240 <= height <= 3840):
            return {
                "success": False,
                "error": "resize width/height must be between 240 and 3840 CSS pixels",
            }
        page, target_id = self._resolve_page(target_id)
        page.set_viewport_size({"width": width, "height": height})
        actual = page.viewport_size or {"width": width, "height": height}
        return {
            "success": True,
            "data": {
                "target_id": target_id,
                "width": int(actual.get("width") or width),
                "height": int(actual.get("height") or height),
                "url": safe_page_url(page),
            },
        }

    def file_upload(
        self, files, target_id=None, ref=None, selector=None, timeout_ms=None
    ):
        if not isinstance(files, list) or not files:
            return {"success": False, "error": "file_upload requires files"}
        paths = [str(path) for path in files if str(path).strip()]
        if not paths:
            return {"success": False, "error": "file_upload requires files"}
        page, target_id = self._resolve_page(target_id)
        chooser = self.file_choosers.get(target_id)
        if chooser is not None:
            chooser.set_files(paths)
            self.file_choosers[target_id] = None
            return {
                "success": True,
                "data": {
                    "target_id": target_id,
                    "files": paths,
                    "via": "file_chooser",
                    "url": safe_page_url(page),
                },
            }
        if ref or selector:
            locator, meta = self._resolve_locator(
                page, target_id, {"ref": ref, "selector": selector}
            )
            locator.set_input_files(paths, timeout=self._timeout_ms(timeout_ms))
            return {
                "success": True,
                "data": {
                    "target_id": target_id,
                    "files": paths,
                    "via": "input",
                    "url": safe_page_url(page),
                    **meta,
                },
            }
        return {
            "success": False,
            "error": "No pending file chooser. Click the upload control first, or pass ref/selector of an <input type=file>.",
        }

    def handle_dialog(self, accept=True, prompt_text=None, target_id=None):
        page, target_id = self._resolve_page(target_id)
        dialog = self.dialogs.get(target_id)
        accepted = bool(accept)
        if dialog is None:
            # 没有待处理的对话框：把这次应答预置给下一个对话框。页面在同步
            # 事件里弹框时渲染线程被占住，动作要等框被处理才返回，所以
            # 「先 arm 再触发」是不拖死会话的唯一用法。
            self.dialog_answers[target_id] = {
                "accept": accepted,
                "prompt_text": prompt_text,
            }
            return {
                "success": True,
                "data": {
                    "target_id": target_id,
                    "armed": True,
                    "accepted": accepted,
                    "text": "Armed: the next page dialog will be %s automatically."
                    % ("accepted" if accepted else "dismissed"),
                    "url": safe_page_url(page),
                },
            }
        self.dialogs[target_id] = None
        try:
            if accepted:
                if str(getattr(dialog, "type", "")).lower() == "prompt":
                    dialog.accept("" if prompt_text is None else str(prompt_text))
                else:
                    dialog.accept()
            else:
                dialog.dismiss()
        except Exception as exc:
            return {"success": False, "error": "Failed to handle dialog: %s" % exc}
        return {
            "success": True,
            "data": {
                "target_id": target_id,
                "accepted": accepted,
                "text": ("Accepted" if accepted else "Dismissed")
                + " the page dialog.",
                "url": safe_page_url(page),
            },
        }

    def read_network(self, target_id=None, clear=False):
        page, target_id = self._resolve_page(target_id)
        entries = list(self.network_logs.get(target_id, ()))
        if clear:
            self.network_logs[target_id].clear()
        text = "\n".join(json.dumps(entry, ensure_ascii=False) for entry in entries)
        if not text:
            text = "(no network requests recorded)"
        return {
            "success": True,
            "data": {
                "target_id": target_id,
                "entries": entries,
                "count": len(entries),
                "text": text,
                "url": safe_page_url(page),
            },
        }

    def status(self):
        return {
            "success": True,
            "data": {
                "status": "ready",
                "mode": self.mode,
                "tabs": self._tabs_state(),
                "active_target_id": self.active_target_id,
            },
        }

    def list_tabs(self):
        return {
            "success": True,
            "data": {
                "tabs": self._tabs_state(),
                "active_target_id": self.active_target_id,
            },
        }

    def open_tab(self, url=None, timeout_ms=None, preview_root=None, preview_path=None):
        if preview_root and preview_path:
            url = self._preview_url(preview_root, preview_path)
        if url and not has_url_scheme(url):
            return {"success": False, "error": missing_scheme_message(url)}
        if url:
            allowed, reason = self.policy.check(url)
            if not allowed:
                return {"success": False, "error": "Navigation blocked: %s" % reason}
        target_id, page = self._new_page()
        if page is None:
            return {
                "success": False,
                "error": "Browser session reached max tabs limit (%s)" % self.args.max_tabs,
            }
        if preview_root:
            self._install_preview(page, preview_root)
        response = None
        if url:
            try:
                response = page.goto(
                    url, wait_until="domcontentloaded", timeout=self._timeout_ms(timeout_ms)
                )
            except Exception:
                self._stop_page_load(page)
                raise
            verdict = self._final_url_verdict(page)
            if verdict is not None:
                return verdict
        data = {
            "target_id": target_id,
            "title": page.title(),
            "url": page.url,
            "tabs": self._tabs_state(),
            "active_target_id": self.active_target_id,
        }
        data.update(http_metadata(response))
        return {"success": True, "data": data}

    def focus_tab(self, target_id=None, index=None):
        try:
            target_id = self._resolve_tab_target(target_id, index)
        except ValueError as exc:
            return {"success": False, "error": str(exc)}
        page, target_id = self._resolve_page(target_id)
        self.active_target_id = target_id
        page.bring_to_front()
        return {
            "success": True,
            "data": {
                "target_id": target_id,
                "title": page.title(),
                "url": page.url,
                "tabs": self._tabs_state(),
                "active_target_id": self.active_target_id,
            },
        }

    def close_tab(self, target_id=None, index=None):
        try:
            target_id = self._resolve_tab_target(target_id, index)
        except ValueError as exc:
            return {"success": False, "error": str(exc)}
        page, target_id = self._resolve_page(target_id)
        try:
            page.close()
        except Exception:
            pass
        self.pages.pop(target_id, None)
        self.pages_by_key.pop(id(page), None)
        self.refs.pop(target_id, None)
        self.page_generations.pop(target_id, None)
        self.page_identities.pop(target_id, None)
        self.page_states.pop(target_id, None)
        self.console_logs.pop(target_id, None)
        self.network_logs.pop(target_id, None)
        self.dialogs.pop(target_id, None)
        self.file_choosers.pop(target_id, None)
        if not self.pages:
            new_target_id, _ = self._new_page()
            self.active_target_id = new_target_id
        elif self.active_target_id == target_id:
            self.active_target_id = next(iter(self.pages))
        return {
            "success": True,
            "data": {
                "closed": True,
                "target_id": target_id,
                "tabs": self._tabs_state(),
                "active_target_id": self.active_target_id,
            },
        }

    def navigate(self, url, target_id=None, timeout_ms=None, preview_root=None, preview_path=None):
        page, target_id = self._resolve_page(target_id)
        if preview_root and preview_path:
            # 工作区里的 HTML 直接以预览域名打开：无需自建 HTTP 服务，也不受
            # file:// 策略限制，页面里的相对资源仍然可用。
            self._install_preview(page, preview_root)
            url = self._preview_url(preview_root, preview_path)
        if not url:
            return {"success": False, "error": "Missing 'url' parameter"}
        if not has_url_scheme(url):
            return {"success": False, "error": missing_scheme_message(url)}
        allowed, reason = self.policy.check(url)
        if not allowed:
            return {"success": False, "error": "Navigation blocked: %s" % reason}
        # Clear refs before the request: even a failed navigation can replace
        # the document with an error page, and selectors from the old page must
        # not silently match a different element on the new one.
        self._clear_refs(target_id)
        response = None
        for attempt in range(3):
            try:
                response = page.goto(
                    url, wait_until="domcontentloaded", timeout=self._timeout_ms(timeout_ms)
                )
                break
            except Exception as exc:
                # Stop the timed-out load before a same-URL retry. Chromium can
                # still report one in-flight interruption after window.stop()
                # or the blank reset, so only this specific race earns a retry.
                self._stop_page_load(page)
                interrupted = "interrupted by another navigation" in str(exc) or "ERR_ABORTED" in str(exc)
                if attempt < 2 and interrupted:
                    # Let the driver finish processing the cancelled navigation
                    # before issuing the next one; immediate goto can otherwise
                    # be interrupted by the cleanup that just returned.
                    page.wait_for_timeout(50)
                    continue
                return {"success": False, "error": str(exc), "data": failure_details(exc, url)}
        verdict = self._final_url_verdict(page)
        if verdict is not None:
            return verdict
        generation = self._refresh_page_generation(page, target_id)
        data = {
            "target_id": target_id,
            "page_generation": generation,
            "title": page.title(),
            "url": page.url,
            "tabs": self._tabs_state(),
        }
        data.update(http_metadata(response))
        return {"success": True, "data": data}

    def _stop_page_load(self, page):
        try:
            page.evaluate("() => window.stop()")
        except Exception:
            pass
        try:
            page.goto(
                "about:blank",
                wait_until="domcontentloaded",
                timeout=min(self.timeout_ms, 1000),
            )
        except Exception:
            pass

    def _final_url_verdict(self, page):
        """A redirect can land somewhere the entry URL never named."""
        allowed, reason = self.policy.check(page.url)
        if allowed:
            return None
        try:
            page.goto("about:blank", wait_until="domcontentloaded", timeout=self.timeout_ms)
        except Exception:
            pass
        return {"success": False, "error": "Navigation ended at a blocked address: %s" % reason}

    def snapshot(self, target_id=None, fmt="role", interactive=True, compact=True, max_chars=12000,
                 ready_timeout_ms=None):
        max_chars = char_budget(max_chars)
        page, target_id = self._resolve_page(target_id)
        # DOMContentLoaded precedes client rendering. Retry only an empty or
        # interrupted observation; populated pages pay no readiness delay.
        grace_ms = min(self._timeout_ms(ready_timeout_ms if ready_timeout_ms is not None else 1500), 5000)
        if ready_timeout_ms == 0:
            grace_ms = 0
        deadline = time.monotonic() + grace_ms / 1000
        # A new observation owns a distinct ref namespace even when the page
        # did not change. An old e1 must never silently point at a new element.
        self._clear_refs(target_id)
        last = None
        while True:
            url = safe_page_url(page)
            try:
                generation, identity = self._refresh_page_state(page, target_id)
                lines, refs, truncated, duplicates = self._collect(
                    page, fmt, interactive, compact, max_chars
                )
                title = safe_page_title(page)
                tabs = self._tabs_state()
                _, current_identity = self._refresh_page_state(page, target_id)
                # DOM mutations (clocks, feeds, ads) are normal. Only a real
                # document/frame identity change makes the collected refs
                # ambiguous enough to retry.
                if (
                    identity is None
                    or current_identity is None
                    or identity != current_identity
                    or url != safe_page_url(page)
                ):
                    raise RuntimeError("Page changed while taking snapshot")
            except Exception as exc:
                transient = any(message in str(exc) for message in (
                    "Execution context was destroyed", "Cannot find context",
                    "Frame was detached", "Page changed while taking snapshot",
                ))
                if not transient:
                    raise
                if last is not None and time.monotonic() >= deadline:
                    # A page that keeps reloading must not make observation
                    # impossible. The last complete scan is still a usable
                    # selector snapshot; ref actions recover by selector.
                    break
                if time.monotonic() >= deadline:
                    raise
            else:
                last = (lines, refs, truncated, duplicates, title, url, generation)
                if lines or truncated or time.monotonic() >= deadline:
                    break
            remaining_ms = (deadline - time.monotonic()) * 1000
            if remaining_ms > 0:
                page.wait_for_timeout(min(50, remaining_ms))
        if last is None:
            raise RuntimeError("Page changed while taking snapshot")
        lines, refs, truncated, duplicates, title, url, generation = last
        refs_map = {item["ref"]: item for item in refs}
        self.refs[target_id] = refs_map
        text = "\n".join(lines).strip()
        for tab in tabs:
            if tab["target_id"] == target_id:
                tab.update(url=url, title=title)
        return {
            "success": True,
            "data": {
                "target_id": target_id,
                "page_generation": generation,
                "title": title,
                "url": url,
                "tabs": tabs,
                "format": fmt,
                "snapshot": text,
                "stats": {
                    "lines": len(lines),
                    "chars": len(text),
                    "refs": len(refs_map),
                    "duplicates": duplicates,
                    "frames": len(self._reachable_frames(page)),
                },
                "truncated": truncated,
                "blocked": self._drain_blocked(),
            },
        }

    def _collect(self, page, fmt, interactive, compact, max_chars):
        """Snapshot every reachable frame; refs remember which frame they came from."""
        lines = []
        refs = []
        ref_start = 0
        used = 0
        truncated = False
        duplicates = 0
        main = page.main_frame
        target_id = self.pages_by_key[id(page)]
        generation = self.page_generations[target_id]
        frames = self._reachable_frames(page)
        for frame in frames:
            is_main = frame is main or frame.parent_frame is None
            header = "" if is_main else "## frame url=%s" % (frame.url or "about:blank")
            overhead = (len(header) + 1 if header else 0) + (1 if lines else 0)
            remaining = max_chars - used - overhead
            if remaining <= 0:
                truncated = True
                break
            frame_path = [] if is_main else self._frame_path(frame)
            try:
                payload = frame.evaluate(
                    SNAPSHOT_JS,
                    {
                        "fmt": fmt,
                        "interactive": interactive,
                        "compact": compact,
                        "ref_start": ref_start,
                        "ref_prefix": "g%d-" % generation,
                        "max_chars": remaining,
                    },
                )
            except Exception as exc:
                if is_main:
                    raise
                message = "## frame unreadable (%s)" % _short(str(exc))
                if len(message) + used + overhead <= max_chars:
                    lines.append(message)
                    used += len(message) + overhead
                truncated = True
                continue
            if not is_main:
                lines.append(header)
            for item in payload.get("refs") or []:
                entry = dict(item)
                entry["frame_path"] = list(frame_path)
                # Reopening an iframe after a self-refresh can change its host
                # path; the URL is the more durable fallback for ref recovery.
                entry["frame_url"] = frame.url or "about:blank"
                entry["page_generation"] = generation
                refs.append(entry)
            lines.extend(payload.get("lines") or [])
            used += len("\n".join(payload.get("lines") or [])) + overhead
            ref_start += int(payload.get("count") or 0)
            duplicates += int(payload.get("duplicates") or 0)
            if payload.get("truncated"):
                truncated = True
                break
        return lines, refs, truncated, duplicates

    def _reachable_frames(self, page):
        try:
            return list(page.frames)
        except Exception:
            return []

    def _bump_page_generation(self, target_id):
        self.page_generations[target_id] = self.page_generations.get(target_id, 0) + 1
        return self.page_generations[target_id]

    def _invalidate_refs(self, target_id):
        """A new document generation starts, but old refs stay available.

        Self-refreshing pages, SPAs and live feeds replace DOM nodes without
        navigating. Their refs can be re-resolved by selector, so keeping them
        is what makes the next click survive a refresh.
        """
        return self._bump_page_generation(target_id)

    def _clear_refs(self, target_id):
        self.refs[target_id] = {}
        return self._bump_page_generation(target_id)

    def _read_page_state(self, page):
        states = []
        for frame in self._reachable_frames(page):
            try:
                state = frame.evaluate(PAGE_STATE_JS)
                # Playwright creates fresh Python Frame wrappers on each
                # `page.frames` access. Their Python `id()` is not a page
                # identity and would invalidate every ref action.
                states.append((frame.url, tuple(state)))
            except Exception:
                # Keep a stable marker instead of failing the whole read: one
                # cross-origin or navigating frame must not make observation
                # and ref recovery impossible.
                states.append((frame.url, ("unreadable", frame.url)))
        return tuple(states)

    @staticmethod
    def _identity_of(states):
        if states is None:
            return None
        # [token, revision, href]: the document token changes on navigation,
        # while revision changes on every DOM mutation and must not invalidate
        # refs by itself.
        return tuple((url, values[0] if values else None) for url, values in states)

    def _refresh_page_state(self, page, target_id):
        signature = self._read_page_state(page)
        if signature is None:
            # A navigation/refresh is in flight; keep the previous generation
            # instead of failing the caller on a transient execution-context
            # loss.
            return self.page_generations.get(target_id, 0), None
        identity = self._identity_of(signature)
        previous = self.page_identities.get(target_id)
        if previous is not None and previous != identity:
            previous_urls = tuple(url for url, _ in previous)
            current_urls = tuple(url for url, _ in identity)
            if previous_urls != current_urls:
                # A different URL is a real navigation; selectors from the old
                # page must not silently match a new page.
                self._clear_refs(target_id)
            else:
                # Same URL, new document token: a reload/self-refresh. Keep
                # refs so the next action can re-resolve them by selector.
                self._invalidate_refs(target_id)
        self.page_identities[target_id] = identity
        self.page_states[target_id] = signature
        return self.page_generations.get(target_id, 0), identity

    def _refresh_page_generation(self, page, target_id):
        generation, _ = self._refresh_page_state(page, target_id)
        return generation

    def _page_revision_digest(self, target_id):
        signature = self.page_states.get(target_id)
        if signature is None:
            return ""
        return hashlib.sha256(repr(signature).encode("utf-8")).hexdigest()[:16]

    def _frame_path(self, frame):
        """frame_locator hops from the main page down to `frame`."""
        hops = []
        current = frame
        while current is not None and current.parent_frame is not None:
            parent = current.parent_frame
            try:
                handle = current.frame_element()
                selector = parent.evaluate(HOST_PATH_JS, handle)
            except Exception:
                return hops
            hops.insert(0, selector)
            current = parent
        return hops

    def _drain_blocked(self):
        # Report policy blocks without echoing an unbounded list.
        recent = self.blocked[-3:]
        del self.blocked[:]
        return recent

    def act(self, request, target_id=None):
        if not isinstance(request, dict):
            return {"success": False, "error": "Browser act 'request' must be an object"}
        kind = str(request.get("kind", "")).strip().lower()
        if not kind:
            return {"success": False, "error": "Browser act request missing 'kind'"}
        if kind == "batch":
            return self.batch(request, target_id)
        if kind == "observe_text":
            return self.read_page(
                target_id or request.get("target_id"),
                max_chars=char_budget(request.get("max_chars")),
                cursor=request.get("cursor"),
            )
        page, target_id = self._resolve_page(target_id or request.get("target_id"))
        if kind == "console":
            return self.read_console(target_id, clear=bool(request.get("clear", False)))
        if kind == "wait":
            return self._wait(page, target_id, request)
        if kind == "back":
            self._clear_refs(target_id)
            page.go_back(wait_until="domcontentloaded", timeout=self._timeout_ms(request.get("timeout_ms")))
            return self._action_result(page, target_id, kind)
        if kind == "evaluate":
            expression = request.get("script") or request.get("expression")
            if not expression:
                return {"success": False, "error": "Browser evaluate missing 'script' or 'expression'"}
            result = page.evaluate(expression)
            verdict = self._final_url_verdict(page)
            if verdict is not None:
                return verdict
            payload = {"target_id": target_id, "kind": "evaluate", "result": result,
                       "url": page.url, "page_generation": self._refresh_page_generation(page, target_id)}
            blocked = self._drain_blocked()
            if blocked:
                payload["blocked"] = blocked
            return {"success": True, "data": payload}
        if kind == "close":
            return self.close_tab(target_id)
        if kind == "navigate":
            return self.navigate(
                request.get("url"), target_id, request.get("timeout_ms")
            )
        if kind == "press" and not request.get("ref") and not request.get("selector"):
            key = request.get("key")
            if not key:
                return {"success": False, "error": "Browser press missing 'key'"}
            page.keyboard.press(str(key))
            return self._action_result(page, target_id, kind, extra={"key": key})
        if kind == "scroll":
            return self._wheel(page, target_id, request)
        if kind == "drag" and _is_pointer_drag(request):
            return self._pointer_drag(page, target_id, request)
        locator_request = ({"ref": request.get("from_ref"), "selector": request.get("from_selector")}
                           if kind == "drag" else request)
        locator, locator_meta = self._resolve_locator(page, target_id, locator_request)
        timeout_ms = self._element_timeout_ms(request)
        if kind == "click":
            if bool(request.get("double_click", False)):
                locator.dblclick(timeout=timeout_ms)
            else:
                locator.click(timeout=timeout_ms)
            return self._action_result(page, target_id, kind, extra=locator_meta)
        if kind in ("type", "fill"):
            text = request.get("text")
            if text is None:
                return {"success": False, "error": "Browser type/fill missing 'text'"}
            try:
                locator.fill(str(text), timeout=timeout_ms)
                if request.get("submit"):
                    locator.press("Enter", timeout=timeout_ms)
            except Exception as exc:
                message = "Browser input failed (%s)" % type(exc).__name__
                return {
                    "success": False,
                    "error": message,
                    "data": failure_details(
                        exc, phase="interaction", public_message=message
                    ),
                }
            return self._action_result(page, target_id, kind, extra=locator_meta)
        if kind == "press":
            key = request.get("key")
            if not key:
                return {"success": False, "error": "Browser press missing 'key'"}
            locator.press(str(key), timeout=timeout_ms)
            extra = dict(locator_meta)
            extra["key"] = key
            return self._action_result(page, target_id, kind, extra=extra)
        if kind == "hover":
            locator.hover(timeout=timeout_ms)
            return self._action_result(page, target_id, kind, extra=locator_meta)
        if kind == "select":
            value = request.get("value")
            if value is None:
                value = request.get("text")
            if value is None:
                return {"success": False, "error": "Browser select missing 'value' or 'text'"}
            try:
                # 页面的 value 常是内部 id，模型更容易看到可见文字；
                # 先用 value 精确匹配，未命中再按 label 兜底。
                locator.select_option(value=value, timeout=min(timeout_ms, 1500))
            except Exception:
                locator.select_option(label=value, timeout=timeout_ms)
            return self._action_result(page, target_id, kind, extra=locator_meta)
        if kind == "drag":
            target_locator, target_meta = self._resolve_locator(
                page,
                target_id,
                {
                    "ref": request.get("to_ref"),
                    "selector": request.get("to_selector"),
                    "text": request.get("to_text"),
                },
            )
            locator.drag_to(target_locator, timeout=timeout_ms)
            extra = dict(locator_meta)
            extra.update(target_meta)
            return self._action_result(page, target_id, kind, extra=extra)
        return {"success": False, "error": "Unsupported browser act kind: %s" % kind}

    def batch(self, request, target_id=None):
        """Flat, bounded step list: nesting cannot multiply one call's work."""
        steps = request.get("steps", [])
        if not isinstance(steps, list):
            return {"success": False, "error": "Browser batch 'steps' must be an array"}
        if not 1 <= len(steps) <= 10:
            return {"success": False, "error": "Browser batch requires 1 to 10 steps"}
        for step in steps:
            if not isinstance(step, dict) or not step.get("kind"):
                return {"success": False, "error": "Browser batch steps require an object with 'kind'"}
            if isinstance(step, dict) and str(step.get("kind", "")).strip().lower() == "batch":
                return {"success": False, "error": "Browser batch steps must not nest batch"}
            if str(step["kind"]).strip().lower() not in {
                "type", "fill", "click", "press", "select", "hover", "drag",
                "wait", "navigate", "back", "observe_text",
            }:
                return {"success": False, "error": "Unsupported browser batch step kind"}
        results = []
        # Evidence text is bounded once for the whole batch so ten read steps
        # cannot multiply the single-observation budget by ten.
        text_budget = 12000
        for index, step in enumerate(steps):
            kind = str(step.get("kind", "")).strip().lower()
            step_request = step
            if kind == "observe_text":
                step_request = dict(step)
                step_request["max_chars"] = min(
                    char_budget(step.get("max_chars")),
                    max(text_budget, 1),
                )
            try:
                result = self.act(step_request, target_id)
            except ValueError as exc:
                # Our own validation/ref errors carry actionable recovery text
                # and never include user inputs.
                result = {"success": False, "error": str(exc)}
            except Exception as exc:
                # Playwright errors can contain locator.fill arguments. Report
                # the failed operation and type without echoing user inputs.
                result = {"success": False, "error": "Browser %s failed (%s)" % (kind, type(exc).__name__)}
            if not result.get("success"):
                return {"success": False, "error": result.get("error", "Batch step failed"),
                        "data": {"completed_steps": len(results), "failed_step": index + 1,
                                 "results": results}}
            data = result.get("data") or {}
            entry = {
                key: data[key]
                for key in (
                    "kind", "target_id", "url", "content", "truncated",
                    "has_more", "next_cursor", "ref", "ref_recovered",
                )
                if key in data
            }
            entry.setdefault("kind", kind)
            if kind == "observe_text" and isinstance(entry.get("content"), str):
                text_budget = max(text_budget - len(entry["content"]), 0)
            results.append(entry)
        page, resolved = self._resolve_page(target_id)
        return {"success": True, "data": {"target_id": resolved, "completed_steps": len(results),
                                          "results": results, "url": page.url}}

    def screenshot(self, target_id=None, full_page=False):
        page, target_id = self._resolve_page(target_id)
        content = page.screenshot(full_page=full_page)
        data = {
            "target_id": target_id,
            "url": page.url,
            "format": "png",
            "image_base64": base64.b64encode(content).decode("utf-8"),
            "full_page": full_page,
        }
        data.update(self.console_summary(target_id))
        return {"success": True, "data": data}

    def read_page(self, target_id=None, max_chars=40000, cursor=None):
        page, target_id = self._resolve_page(target_id)
        generation = self._refresh_page_generation(page, target_id)
        revision = self._page_revision_digest(target_id)
        offset = 0
        if cursor:
            try:
                state = self._decode_page_cursor(cursor)
            except (TypeError, ValueError, json.JSONDecodeError):
                result = validation_failure(
                    "Invalid browser page cursor; call browser(action=observe_text) without a cursor."
                )
                result["data"]["error_code"] = "BROWSER_PAGE_CURSOR_INVALID"
                return result
            target_changed = state.get("target_id") != target_id
            document_changed = int(state.get("page_generation", -1)) != generation
            content_changed = state.get("revision") != revision
            if target_changed or document_changed or content_changed:
                reason = (
                    "tab_changed"
                    if target_changed
                    else "document_changed"
                    if document_changed
                    else "dom_content_changed"
                )
                message = (
                    "Browser page cursor is stale because %s. Restart observe_text without a cursor; "
                    "for a dynamic page, use one read with a larger max_chars (up to 40000) instead "
                    "of paginating a changing DOM." % reason.replace("_", " ")
                )
                return {
                    "success": False,
                    "error": message,
                    "data": {
                        "code": "TOOL_BROWSER_PAGE_CURSOR_STALE",
                        "error_code": "BROWSER_PAGE_CURSOR_STALE",
                        "phase": "observation",
                        "retryable": False,
                        "reason": reason,
                        "failure_summary": message,
                        "next_step_hint": "Call observe_text without cursor and without reusing this stale cursor; dynamic pages should be read once with a larger max_chars.",
                        "target_id": target_id,
                        "page_generation": generation,
                    },
                }
            offset = int(state.get("offset", 0))
        content, has_more, scan_truncated = self._read_all_frames(
            page, max(1, int(max_chars)), offset
        )
        next_cursor = None
        if has_more:
            next_cursor = self._encode_page_cursor(
                target_id, generation, revision, offset + js_code_unit_count(content)
            )
        return {
            "success": True,
            "data": {
                "target_id": target_id,
                "title": safe_page_title(page),
                "url": safe_page_url(page),
                "content": content,
                "truncated": has_more or scan_truncated,
                "has_more": has_more,
                "next_cursor": next_cursor,
                "page_generation": generation,
            },
        }

    def _read_all_frames(self, page, max_chars, offset=0):
        chunks = []
        position = 0
        scan_truncated = False
        remaining = max_chars
        has_more = False
        for frame in self._reachable_frames(page):
            header = "" if frame is page.main_frame or frame.parent_frame is None else "## frame url=%s\n" % (frame.url or "about:blank")
            # A one-character probe establishes whether this frame has readable
            # text without materialising it.  Empty frames have never been part
            # of the old read_page output and therefore have no separator.
            probe, _, probe_truncated, _ = extract_readable(frame, 1)
            scan_truncated = scan_truncated or probe_truncated
            if not probe:
                continue
            prefix = ("\n\n" if position else "") + header
            segment_start = position
            body_start = segment_start + js_code_unit_count(prefix)
            part = ""
            if remaining and segment_start <= offset < body_start:
                prefix_start = max(0, offset - segment_start)
                part = take_characters(js_slice(prefix, prefix_start), remaining)
                remaining -= len(part)

            body_offset = max(0, offset - body_start)
            body_budget = remaining
            body, body_total, body_truncated, body_stopped = extract_readable(
                frame, body_budget, body_offset
            )
            scan_truncated = scan_truncated or body_truncated
            if body_budget:
                part += body
                remaining -= len(body)
            if part:
                chunks.append(part)
            # A stopped scan proves the body continues past the requested
            # window.  No full-page cache is needed to issue the next cursor.
            if body_stopped:
                has_more = not scan_truncated
                break
            position = body_start + body_total
            if remaining <= 0:
                # We consumed the requested window exactly.  A cheap one-char
                # read at its boundary tells whether there is another page.
                _, tail_total, tail_truncated, _ = extract_readable(frame, 0, body_total)
                scan_truncated = scan_truncated or tail_truncated
                has_more = tail_total > body_total and not scan_truncated
                break
        else:
            has_more = False
        return "".join(chunks), has_more, scan_truncated

    def _encode_page_cursor(self, target_id, generation, revision, offset):
        payload = json.dumps(
            {"v": 1, "target_id": target_id, "page_generation": generation,
             "revision": revision, "offset": offset},
            separators=(",", ":"), sort_keys=True,
        ).encode("utf-8")
        signature = hmac.digest(self._page_cursor_secret, payload, "sha256")[:16]
        return base64.urlsafe_b64encode(payload + signature).decode("ascii").rstrip("=")

    def _decode_page_cursor(self, cursor):
        if not isinstance(cursor, str) or len(cursor) > 512:
            raise ValueError("invalid cursor")
        raw = base64.urlsafe_b64decode(cursor + "=" * (-len(cursor) % 4))
        if len(raw) <= 16:
            raise ValueError("invalid cursor")
        payload, signature = raw[:-16], raw[-16:]
        expected = hmac.digest(self._page_cursor_secret, payload, "sha256")[:16]
        if not hmac.compare_digest(signature, expected):
            raise ValueError("invalid cursor")
        state = json.loads(payload.decode("utf-8"))
        offset = state.get("offset")
        revision = state.get("revision")
        if (state.get("v") != 1 or not isinstance(state.get("target_id"), str)
                or not isinstance(state.get("page_generation"), int)
                or not isinstance(revision, str) or len(revision) > 128
                or isinstance(offset, bool) or not isinstance(offset, int)
                or offset < 0 or offset > 4_000_000):
            raise ValueError("invalid cursor")
        return state

    def _new_page(self):
        limit = max(int(self.args.max_tabs), 1)
        if len(self.pages) >= limit:
            return None, None
        target_id, page = self._register(self.context.new_page())
        self.active_target_id = target_id
        try:
            page.bring_to_front()
        except Exception:
            pass
        return target_id, page

    def _element_timeout_ms(self, request):
        if request.get("timeout_ms") is not None or request.get("timeout_secs") is not None:
            return self._timeout_ms(request.get("timeout_ms"), request.get("timeout_secs"))
        # Navigation may need a long budget; a missing or covered element should
        # not stall an agent for the same 60 seconds before it can re-observe.
        return min(self.timeout_ms, 5000)

    def _timeout_ms(self, value=None, seconds=None):
        if value is None and seconds is not None:
            try:
                return min(max(int(seconds) * 1000, 1), self.timeout_ms * 4)
            except Exception:
                return self.timeout_ms
        if value is None:
            return self.timeout_ms
        try:
            timeout_ms = int(value)
        except Exception:
            return self.timeout_ms
        return min(max(timeout_ms, 1), self.timeout_ms * 4)

    def _resolve_page(self, target_id=None):
        if target_id:
            target_id = str(target_id)
            page = self.pages.get(target_id)
            if page is not None:
                self.active_target_id = target_id
                return page, target_id
            raise ValueError("Unknown browser target_id: %s" % target_id)
        if self.active_target_id and self.active_target_id in self.pages:
            return self.pages[self.active_target_id], self.active_target_id
        if not self.pages:
            return self._new_page()
        target_id = next(iter(self.pages))
        self.active_target_id = target_id
        return self.pages[target_id], target_id

    def _resolve_tab_target(self, target_id=None, index=None):
        if target_id:
            return target_id
        if index is not None:
            try:
                index = int(index)
            except (TypeError, ValueError):
                raise ValueError("Browser tab index must be a non-negative integer")
            if index < 0:
                raise ValueError("Browser tab index must be a non-negative integer")
            tabs = self._tabs_state()
            if index >= len(tabs):
                raise ValueError(
                    "Browser tab index out of range (0-%d)" % max(len(tabs) - 1, 0)
                )
            return tabs[index]["target_id"]
        return None

    def _tabs_state(self):
        tabs = []
        # Copied: a popup can be adopted by the event callback while this list is
        # being built, and mutating the registry mid-iteration raises.
        for target_id, page in list(self.pages.items()):
            tabs.append(
                {
                    "target_id": target_id,
                    "title": safe_page_title(page),
                    "url": safe_page_url(page),
                    "active": target_id == self.active_target_id,
                }
            )
        return tabs

    def _resolve_locator(self, page, target_id, request):
        ref_id = request.get("ref")
        if ref_id:
            ref_id = str(ref_id)
            # Refresh before reading the map: a real navigation clears it, and
            # the old ref must then fail instead of being re-resolved on a
            # different page.
            generation = self._refresh_page_generation(page, target_id)
            ref = self.refs.get(target_id, {}).get(ref_id)
            if ref is None:
                raise ValueError(
                    "Unknown browser ref: %s. The page was observed again or the tab changed; call browser(action=observe_refs) and use its new refs." % ref_id
                )
            selector = ref.get("selector")
            if not selector:
                raise ValueError("Browser ref %s has no selector mapping" % ref_id)
            recovered = ref.get("page_generation") != generation
            locator = self._locator_for_ref(page, ref, recovered)
            if recovered:
                # A same-URL reload or self-refresh keeps the element's selector
                # but replaces the document. Give the refreshed page a short
                # window to render it again; only then call the ref dead.
                deadline = time.monotonic() + 0.8
                while True:
                    try:
                        count = locator.count()
                    except Exception:
                        count = 0
                    if count > 0:
                        break
                    if time.monotonic() >= deadline:
                        raise ValueError(
                            "Browser ref %s is stale after the page refreshed; the element is still missing. Call browser(action=observe_refs) and use its new refs." % ref_id
                        )
                    page.wait_for_timeout(100)
                    locator = self._locator_for_ref(page, ref, True)
            meta = {"ref": ref_id}
            if recovered:
                meta["ref_recovered"] = True
            return locator, meta
        selector = request.get("selector")
        if selector:
            return page.locator(str(selector)).first, {}
        text = request.get("text")
        if text and str(request.get("kind", "")).lower() in ("click", "hover"):
            return page.get_by_text(str(text), exact=False).first, {}
        raise ValueError("Browser action requires 'ref' or 'selector'")

    @staticmethod
    def _locator_for(page, frame_path, selector):
        root = page
        for hop in frame_path:
            root = root.frame_locator(str(hop))
        return root.locator(str(selector)).first

    @classmethod
    def _locator_for_ref(cls, page, ref, recovered):
        selector = str(ref.get("selector"))
        if recovered and ref.get("frame_url"):
            # A refreshed iframe may keep its URL but change the host path.
            frame = next(
                (item for item in page.frames if (item.url or "about:blank") == ref.get("frame_url")),
                None,
            )
            if frame is not None:
                return frame.locator(selector).first
        return cls._locator_for(page, ref.get("frame_path") or [], selector)

    def _wait(self, page, target_id, request):
        timeout_ms = self._timeout_ms(request.get("timeout_ms"), request.get("timeout_secs"))
        state = request.get("state") or "visible"
        if state not in ("visible", "hidden", "attached", "detached"):
            return {"success": False, "error": "Browser wait state must be visible/hidden/attached/detached"}
        selector, text, url, load_state = (request.get(key) for key in ("selector", "text", "url", "load_state"))
        has_condition = any((selector, text, url, load_state))
        # A duration is a fallback pause, never a reason to skip explicit
        # conditions or to delay a condition that is already satisfied.
        if not has_condition and request.get("wait_ms") is not None:
            wait_ms = min(max(int(request["wait_ms"]), 0), timeout_ms)
            page.wait_for_timeout(wait_ms)
            return self._action_result(
                page, target_id, "wait", extra={"wait_ms": wait_ms}
            )
        deadline = time.monotonic() + timeout_ms / 1000

        def remaining_ms():
            # Playwright treats zero as an unbounded timeout.
            return max(1, int((deadline - time.monotonic()) * 1000))

        matched = {}
        if selector:
            page.locator(str(selector)).first.wait_for(state=state, timeout=remaining_ms())
            matched.update(selector=selector, state=state)
        if text:
            page.get_by_text(str(text), exact=False).first.wait_for(state=state, timeout=remaining_ms())
            matched.update(text=text, state=state)
        if url:
            # This matches the current URL; it never initiates a request. The
            # action result still verifies the actual final URL against policy.
            page.wait_for_url(str(url), wait_until="domcontentloaded", timeout=remaining_ms())
            matched["expected_url"] = url
        if load_state:
            page.wait_for_load_state(str(load_state), timeout=remaining_ms())
            matched["load_state"] = load_state
        if has_condition:
            return self._action_result(page, target_id, "wait", extra=matched)
        return {
            "success": False,
            "error": "Browser wait requires one of wait_ms/selector/text/url/load_state",
        }

    def _wheel(self, page, target_id, request):
        """Scroll or zoom with a real wheel event.

        3D canvases read `wheel` directly (OrbitControls zooms on `deltaY`) and
        never emit a scrollable element, so an element-targeted scroll is not a
        substitute: the event has to land at a point on the canvas.
        """
        delta_x = _coerce_int(request.get("delta_x"), 0)
        delta_y = _coerce_int(request.get("delta_y"), 0)
        if delta_x == 0 and delta_y == 0:
            return {
                "success": False,
                "error": "Browser scroll requires a non-zero 'delta_x' or 'delta_y'",
            }
        if abs(delta_x) > WHEEL_MAX_DELTA or abs(delta_y) > WHEEL_MAX_DELTA:
            return {"success": False, "error": "Browser scroll delta is out of range"}
        extra = {"delta_x": delta_x, "delta_y": delta_y}
        timeout_ms = self._element_timeout_ms(request)
        target = any(request.get(key) for key in ("ref", "selector", "text"))
        if target:
            locator, locator_meta = self._resolve_locator(page, target_id, request)
            locator.hover(timeout=timeout_ms)
            extra.update(locator_meta)
        else:
            x = _coerce_int(request.get("x"), None)
            y = _coerce_int(request.get("y"), None)
            if x is not None and y is not None:
                page.mouse.move(max(x, 0), max(y, 0))
                extra["at"] = [max(x, 0), max(y, 0)]
        page.mouse.wheel(delta_x, delta_y)
        return self._action_result(page, target_id, "scroll", extra=extra)

    def _pointer_drag(self, page, target_id, request):
        """Drag by coordinates, emitting intermediate moves.

        A canvas orbit/rotate handler is driven by pointermove events, so a
        single jump to the destination produces no rotation at all. Steps make
        the gesture look like a real drag.
        """
        from_x = _coerce_int(request.get("from_x"), 0)
        from_y = _coerce_int(request.get("from_y"), 0)
        to_x = _coerce_int(request.get("to_x"), 0)
        to_y = _coerce_int(request.get("to_y"), 0)
        steps = _coerce_int(request.get("steps"), 12)
        steps = max(1, min(steps, POINTER_MAX_STEPS))
        page.mouse.move(from_x, from_y)
        page.mouse.down()
        try:
            page.mouse.move(to_x, to_y, steps=steps)
        finally:
            page.mouse.up()
        return self._action_result(
            page,
            target_id,
            "drag",
            extra={
                "from": [from_x, from_y],
                "to": [to_x, to_y],
                "steps": steps,
            },
        )

    def read_console(self, target_id=None, clear=False):
        """Report console output and uncaught errors for one tab.

        The skill checklist asks for "no uncaught exceptions"; without this the
        model can only infer it from the rendered pixels.
        """
        _, target_id = self._resolve_page(target_id)
        entries = list(self.console_logs.get(target_id) or [])
        errors = [item for item in entries if item.get("type") in ("error", "pageerror")]
        warnings = [item for item in entries if item.get("type") == "warning"]
        if clear and self.console_logs.get(target_id) is not None:
            self.console_logs[target_id].clear()
        shown = entries[-CONSOLE_REPORT_LIMIT:]
        lines = []
        for item in shown:
            where = ""
            if item.get("line"):
                where = " (line %s)" % item["line"]
            lines.append("[%s] %s%s" % (item.get("type", "log"), item.get("text", ""), where))
        return {
            "success": True,
            "data": {
                "target_id": target_id,
                "total": len(entries),
                "errors": len(errors),
                "warnings": len(warnings),
                "cleared": bool(clear),
                "truncated": len(entries) > len(shown),
                "entries": shown,
                "text": "\n".join(lines),
            },
        }

    def console_summary(self, target_id):
        """Bounded console counters attached to every action result."""
        entries = list(self.console_logs.get(target_id) or [])
        errors = [item for item in entries if item.get("type") in ("error", "pageerror")]
        warnings = [item for item in entries if item.get("type") == "warning"]
        summary = {}
        if errors:
            summary["console_errors"] = len(errors)
            summary["console_error_samples"] = [
                item.get("text", "") for item in errors[:CONSOLE_SAMPLE_LIMIT]
            ]
        if warnings:
            summary["console_warnings"] = len(warnings)
        return summary

    def _action_result(self, page, target_id, kind, extra=None):
        verdict = self._final_url_verdict(page)
        if verdict is not None:
            return verdict
        payload = {
            "target_id": target_id,
            "page_generation": self._refresh_page_generation(page, target_id),
            "kind": kind,
            "title": safe_page_title(page),
            "url": safe_page_url(page),
            "tabs": self._tabs_state(),
            "active_target_id": self.active_target_id,
        }
        if extra:
            payload.update(extra)
        # 每条动作回执都带上控制台异常计数：模型在同一轮就能判断刚做的
        # 交互是否触发了脚本错误，不必等到下一张截图。
        payload.update(self.console_summary(target_id))
        blocked = self._drain_blocked()
        if blocked:
            payload["blocked"] = blocked
        return {"success": True, "data": payload}


def _short(text, limit=120):
    value = " ".join(str(text).split())
    return value[:limit]


def _coerce_int(value, default):
    """Accept ints and integral floats, reject everything else."""
    if isinstance(value, bool) or value is None:
        return default
    if isinstance(value, int):
        return value
    if isinstance(value, float) and value == int(value):
        return int(value)
    return default


def _is_pointer_drag(request):
    return all(
        _coerce_int(request.get(key), None) is not None
        for key in ("from_x", "from_y", "to_x", "to_y")
    )


def http_metadata(response):
    if response is None:
        return {"http_status": None, "http_ok": None}
    try:
        return {"http_status": int(response.status), "http_ok": bool(response.ok)}
    except Exception:
        return {"http_status": None, "http_ok": None}


def safe_page_title(page):
    try:
        return page.title()
    except Exception:
        return ""


def js_code_unit_count(text):
    """JavaScript slices index UTF-16 code units; Python strings do not."""
    return len(text.encode("utf-16-le", "surrogatepass")) // 2


def js_slice(text, start, end=None):
    """Mirror JavaScript String.slice boundaries while returning Python text."""
    start = max(0, int(start))
    end = None if end is None else max(start, int(end))
    units = 0
    pieces = []
    for char in text:
        width = js_code_unit_count(char)
        next_units = units + width
        if next_units <= start:
            units = next_units
            continue
        if end is not None and units >= end:
            break
        # The caller must never receive half a surrogate pair. A boundary
        # through an astral character is advanced to its next valid boundary.
        if units < start < next_units or (end is not None and units < end < next_units):
            if units < start:
                units = next_units
                continue
            break
        pieces.append(char)
        units = next_units
    return "".join(pieces)


def take_characters(text, limit):
    return "".join(list(text)[:max(0, int(limit))])


def safe_page_url(page):
    try:
        return page.url
    except Exception:
        return ""


def extract_readable(target, max_chars=40000, offset=0, collect=True):
    """Read one frame window without retaining the rest of the page in memory."""
    limit = min(max(int(max_chars if max_chars is not None else 40000), 0), 40000)
    start = max(0, int(offset or 0))
    try:
        result = target.evaluate(READABLE_JS, {
            "offset": start,
            "maxChars": limit if collect else 0,
            # One extra character distinguishes an exact final page from a
            # continuation while keeping each bridge evaluation bounded.
            "stopAfter": start + limit + 1,
            "collect": bool(collect),
        })
        return (
            result.get("content", "")[:limit],
            int(result.get("total", 0)),
            bool(result.get("truncated")),
            bool(result.get("stopped")),
        )
    except Exception:
        try:
            content = target.evaluate(
                "opts => (document.body ? document.body.innerText : '').slice(opts.offset, opts.offset + opts.limit + 1)",
                {"offset": start, "limit": limit},
            )
        except Exception:
            return "", start, True, False
    stopped = len(content) > limit
    return (content[:limit] if collect else "", start + min(len(content), limit + 1), False, stopped)


def char_budget(value):
    # Observation is the noisiest browser output. 12k characters fits a real
    # page's actionable controls without turning every observe into a context
    # dump; callers can still ask for up to 40k.
    return min(max(int(value if value is not None else 12000), 1), 40000)


# Chromium revisions before 1129 (Chromium 128) only understand 4 KiB/16 KiB
# system pages. On Linux AArch64 kernels with 64 KiB pages they abort inside
# PartitionAlloc and can spin forever, so an old bundled revision must never be
# selected there; a distro-patched system browser is the fallback.
LARGE_PAGE_MIN_CHROMIUM_REVISION = 1129
LINUX_SYSTEM_BROWSERS = (
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
    "microsoft-edge",
    "microsoft-edge-stable",
)


def _large_page_aarch64_host():
    if not sys.platform.startswith("linux"):
        return False
    if platform.machine().lower() not in ("aarch64", "arm64"):
        return False
    try:
        page_size = os.sysconf("SC_PAGE_SIZE")
    except (AttributeError, ValueError, OSError):
        return False
    return page_size > 16 * 1024


def _chromium_revision(path):
    for part in Path(path).parts:
        match = re.fullmatch(r"chromium-(\d+)", part)
        if match:
            return int(match.group(1))
    return None


def _bundled_browser_runnable(path):
    if not _large_page_aarch64_host():
        return True
    revision = _chromium_revision(path)
    return revision is None or revision >= LARGE_PAGE_MIN_CHROMIUM_REVISION


def main():
    parser = argparse.ArgumentParser(description="Wunder Browser Bridge")
    parser.add_argument("--headless", action="store_true", default=True)
    parser.add_argument("--no-headless", dest="headless", action="store_false")
    parser.add_argument("--width", type=int, default=1280)
    parser.add_argument("--height", type=int, default=720)
    parser.add_argument("--max-tabs", dest="max_tabs", type=int, default=8)
    parser.add_argument("--timeout", type=int, default=30)
    parser.add_argument("--launch-arg", dest="launch_arg", action="append", default=[])
    parser.add_argument("--mode", default="launch")
    parser.add_argument("--channel", default=None)
    parser.add_argument("--executable-path", dest="executable_path", default=None)
    parser.add_argument("--attach-endpoint", dest="attach_endpoint", default=None)
    parser.add_argument("--cdp-port", dest="cdp_port", type=int, default=0)
    parser.add_argument(
        "--allow-private-network", dest="allow_private_network", action="store_true", default=False
    )
    parser.add_argument(
        "--allow-file-scheme", dest="deny_file_scheme", action="store_false", default=True
    )
    parser.add_argument("--allow-host", dest="allow_host", action="append", default=[])
    args = parser.parse_args()

    # Bundled supplements install the browser under opt/browser and Playwright
    # browsers under <python_root>/ms-playwright. Prefer that bundled Chromium
    # by default so browser tasks never depend on the user's own browser and
    # still run offline. The Rust launcher normally supplies the bundled Chrome
    # through --executable-path; this environment fallback covers direct bridge
    # use. The interpreter lives either directly in <python_root> (Windows
    # embeddable) or in <python_root>/bin (Linux python-build-standalone), so
    # probe both layouts.
    exe_dir = Path(sys.executable).resolve().parent
    supplement_roots = (exe_dir.parent.parent, exe_dir.parent.parent.parent)
    bundled_allowed = os.environ.get("WUNDER_BUNDLED_BROWSER", "1") != "0"
    if bundled_allowed and not os.environ.get("PLAYWRIGHT_BROWSERS_PATH"):
        playwright_dirs = [
            exe_dir / "ms-playwright",
            exe_dir.parent / "ms-playwright",
            exe_dir.parent.parent / "ms-playwright",
        ]
        for root in supplement_roots:
            playwright_dirs.extend((root / "browser", root / "opt" / "browser"))
        for bundled in playwright_dirs:
            # Packs stage the browser as chromium-<revision>/ so the registry
            # resolves it; a bare opt/browser tree is not a registry.
            registries = (
                [
                    entry
                    for entry in bundled.glob("chromium-*")
                    if entry.is_dir() and _bundled_browser_runnable(entry)
                ]
                if bundled.is_dir()
                else []
            )
            if registries:
                os.environ["PLAYWRIGHT_BROWSERS_PATH"] = str(bundled)
                break

    if bundled_allowed and not os.environ.get("WUNDER_BROWSER_BIN"):
        browser_layouts = (
            "chrome-win/chrome.exe",
            "chrome-win64/chrome.exe",
            "chrome-linux64/chrome",
            "chrome-linux-arm64/chrome",
            "chrome-linux/chrome",
            "chrome.exe",
            "chrome",
        )
        browser_candidates = []
        for browser_dir in (
            browser_dir
            for root in supplement_roots
            for browser_dir in (root / "browser", root / "opt" / "browser")
        ):
            for registry in sorted(browser_dir.glob("chromium-*")):
                browser_candidates.extend(registry / layout for layout in browser_layouts)
            browser_candidates.extend(browser_dir / layout for layout in browser_layouts)
        for bundled_chrome in browser_candidates:
            if (
                bundled_chrome.is_file()
                and os.access(str(bundled_chrome), os.X_OK)
                and _bundled_browser_runnable(bundled_chrome)
            ):
                os.environ["WUNDER_BROWSER_BIN"] = str(bundled_chrome)
                break

    if (
        bundled_allowed
        and sys.platform.startswith("linux")
        and not os.environ.get("WUNDER_BROWSER_BIN")
    ):
        # A filtered-out bundled revision (or a browserless pack) leaves the
        # distro browser as the only local option; it is patched for the host
        # kernel, so it also works on 64 KiB-page AArch64.
        for system_browser in LINUX_SYSTEM_BROWSERS:
            resolved = shutil.which(system_browser)
            if resolved:
                os.environ["WUNDER_BROWSER_BIN"] = resolved
                break

    policy = Policy(args)
    try:
        session = BridgeSession(args, policy)
    except Exception as exc:
        respond(
            {
                "success": False,
                "error": "%s: %s" % (type(exc).__name__, exc),
                "traceback": traceback.format_exc(limit=6),
                "phase": "startup",
            }
        )
        return 1
    respond(
        {
            "success": True,
            "data": {
                "status": "ready",
                "mode": session.mode,
                "tabs": session._tabs_state(),
                "active_target_id": session.active_target_id,
                "startup_ms": session.startup_ms,
            },
        }
    )
    try:
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            action = ""
            try:
                command = json.loads(line)
                action = str(command.get("action", "")).strip().lower()
                result = session.handle(command)
                respond(result)
                if (
                    action == "close"
                    and not command.get("target_id")
                    and command.get("index") is None
                ):
                    break
            except SystemExit:
                break
            except Exception as exc:
                respond(
                    {
                        "success": False,
                        "error": "%s: %s" % (type(exc).__name__, exc),
                        "traceback": traceback.format_exc(limit=2),
                    }
                )
                if (
                    action == "close"
                    and not command.get("target_id")
                    and command.get("index") is None
                ):
                    break
    finally:
        session.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
