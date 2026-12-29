// Editing a text file on the server. Loaded on first use: CodeMirror costs
// nothing until a file is opened.

import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import {
  bracketMatching,
  HighlightStyle,
  indentOnInput,
  indentUnit,
  LanguageDescription,
  syntaxHighlighting,
} from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import { highlightSelectionMatches, search, searchKeymap } from "@codemirror/search";
import { Compartment, EditorState, type Text } from "@codemirror/state";
import {
  drawSelection,
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  highlightSpecialChars,
  keymap,
  lineNumbers,
} from "@codemirror/view";
import { tags as t } from "@lezer/highlight";
import { api, type Charset, type TextFile } from "../api";
import { alertDialog, confirmDialog, dialog } from "../dialogs";
import { h } from "../dom";
import { log } from "../store";

const onMac = navigator.userAgent.includes("Mac");
const CHANGED = "文件在打开后被改过";
const CHARSETS: [Charset, string][] = [
  ["UTF-8", "UTF-8"],
  ["GBK", "GBK"],
  ["Big5", "Big5"],
  ["bytes", "原始字节"],
];

const colors = HighlightStyle.define([
  { tag: [t.keyword, t.operatorKeyword, t.modifier], color: "#c792ea" },
  { tag: [t.string, t.special(t.string), t.regexp], color: "#a5e075" },
  { tag: [t.number, t.bool, t.null, t.atom], color: "#f9a26c" },
  { tag: t.comment, color: "#647b85", fontStyle: "italic" },
  { tag: [t.function(t.variableName), t.function(t.propertyName), t.labelName], color: "#7dd3fc" },
  { tag: [t.typeName, t.className, t.namespace, t.tagName], color: "#fbbf24" },
  { tag: [t.propertyName, t.attributeName], color: "#8fd9d0" },
  { tag: [t.standard(t.variableName), t.self, t.meta], color: "#6ee7b7" },
  { tag: [t.operator, t.punctuation], color: "#9fb3bb" },
  { tag: t.heading, color: "#6ee7b7", fontWeight: "bold" },
  { tag: t.invalid, color: "#f87171" },
]);

const theme = EditorView.theme(
  {
    "&": { height: "100%", color: "var(--text)", backgroundColor: "var(--bg)" },
    "&.cm-focused": { outline: "none" },
    ".cm-scroller": { fontFamily: "var(--mono)", lineHeight: "1.55" },
    ".cm-content": { caretColor: "var(--accent)" },
    ".cm-cursor": { borderLeftColor: "var(--accent)" },
    "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground": {
      backgroundColor: "#27505f",
    },
    ".cm-gutters": { color: "var(--muted)", backgroundColor: "var(--panel)", borderRight: "1px solid var(--line)" },
    ".cm-lineNumbers .cm-gutterElement": { minWidth: "44px", padding: "0 10px 0 8px" },
    ".cm-activeLine": { backgroundColor: "#6ee7b70d" },
    ".cm-activeLineGutter": { color: "var(--accent)", backgroundColor: "var(--accent-dim)" },
    ".cm-searchMatch": { backgroundColor: "#fbbf2440" },
    ".cm-searchMatch-selected": { backgroundColor: "#fbbf2480" },
    ".cm-panels": { color: "var(--text)", backgroundColor: "var(--panel)" },
    ".cm-textfield": { width: "auto", height: "24px", backgroundColor: "var(--bg)", border: "1px solid var(--line-strong)" },
    ".cm-button": { backgroundImage: "none", backgroundColor: "var(--raised)", border: "1px solid var(--line-strong)" },
    ".cm-panel input[type=checkbox]": { width: "13px", height: "13px", verticalAlign: "middle" },
  },
  { dark: true },
);

/** The search panel, in the language of the rest. */
const phrases = EditorState.phrases.of({
  Find: "查找",
  Replace: "替换为",
  next: "下一个",
  previous: "上一个",
  all: "全选",
  "match case": "区分大小写",
  regexp: "正则",
  "by word": "整词",
  replace: "替换",
  "replace all": "全部替换",
  close: "关闭",
  "Go to line": "跳到行",
  go: "跳转",
});

/**
 * The language of a file by its name. Copies keep the extension inside the
 * name, as in `item.lua.bak` or `item.lua_old`.
 */
export function languageFor(name: string, firstLine: string): LanguageDescription | null {
  const parts = name.split(".");
  const names = [name];
  for (let i = parts.length - 1; i >= 1; i--) {
    const extension = parts[i].match(/^[a-z0-9]+/i)?.[0].toLowerCase();
    if (extension) names.push([...parts.slice(0, i), extension].join("."));
  }
  if (/\.(conf|cfg|cnf|env)$/i.test(name)) names.push("x.properties");
  for (const candidate of names) {
    const found = LanguageDescription.matchFilename(languages, candidate);
    if (found) return found;
  }
  const program = firstLine.match(/^#!.*\b(bash|sh|zsh|python|perl|ruby|node|lua)/)?.[1];
  const known = { bash: "Shell", sh: "Shell", zsh: "Shell", node: "JavaScript" }[program ?? ""] ?? program;
  return known ? LanguageDescription.matchLanguageName(languages, known) : null;
}

/** What one press of Tab adds: whatever the file already uses. */
function indentOf(text: string) {
  if (/^\t/m.test(text)) return "\t";
  // One at a time: a long file has too many to pass to `Math.min` at once.
  let smallest = 0;
  for (const match of text.matchAll(/^( +)\S/gm)) {
    const width = match[1].length;
    if (!smallest || width < smallest) smallest = width;
  }
  return " ".repeat(smallest === 2 ? 2 : 4);
}

/** `.bak.20260102-030405`, in local time. */
function backupSuffix() {
  const now = new Date();
  const two = (n: number) => String(n).padStart(2, "0");
  const day = `${now.getFullYear()}${two(now.getMonth() + 1)}${two(now.getDate())}`;
  return `.bak.${day}-${two(now.getHours())}${two(now.getMinutes())}${two(now.getSeconds())}`;
}

let busy = false;

export async function openEditor(options: {
  hostId: string;
  hostName: string;
  path: string;
  /** Called after each save: size and date in the listing have changed. */
  onSaved: () => void;
}) {
  if (busy) return;
  busy = true;
  const { hostId, path } = options;
  const name = path.slice(path.lastIndexOf("/") + 1);
  let file: TextFile;
  try {
    file = await api.readText(hostId, path, null);
  } catch (error) {
    busy = false;
    return alertDialog("无法打开", `${name}\n${error}`);
  }

  let view: EditorView;
  let saved: Text;
  let version = file.version;
  let saving = false;
  const language = new Compartment();
  const dirty = () => !view.state.doc.eq(saved);

  const position = h("span");
  const kind = h("span");
  const endings = h("span");
  const note = h("span", { class: "editor-note" });
  const encoding = h(
    "select",
    { "aria-label": "文件编码", title: "文件编码：保存时使用同一种" },
    ...CHARSETS.map(([value, label]) => h("option", { value }, label)),
  );
  const backup = h("input", { type: "checkbox" });
  backup.checked = localStorage.getItem("backupOnSave") === "1";
  backup.onchange = () => localStorage.setItem("backupOnSave", backup.checked ? "1" : "0");
  const saveButton = h(
    "button",
    { type: "button", class: "button small primary", onclick: () => void save() },
    "保存",
    h("kbd", {}, onMac ? "⌘S" : "Ctrl+S"),
  );

  const modal = dialog(name, escape, "editor");
  modal.header.insertBefore(
    h("span", { class: "editor-path mono", title: path }, `${options.hostName}:${path}`),
    modal.header.lastChild,
  );
  const holder = h("div", { class: "editor-holder" });
  modal.body.append(
    holder,
    h(
      "div",
      { class: "editor-status mono" },
      position,
      note,
      kind,
      endings,
      encoding,
      h("label", { title: "保存前把原内容另存为 文件名.bak.时间" }, backup, "备份原文件"),
      saveButton,
    ),
  );

  function refresh() {
    const head = view.state.selection.main.head;
    const line = view.state.doc.lineAt(head);
    position.textContent = `行 ${line.number}，列 ${head - line.from + 1} · 共 ${view.state.doc.lines} 行`;
    modal.title.textContent = dirty() ? `● ${name}` : name;
    saveButton.disabled = saving || !dirty();
  }

  const say = (text: string, tone = "") => {
    note.textContent = text;
    note.className = `editor-note ${tone}`;
  };

  /** Puts a freshly read file into the editor. */
  function show() {
    const state = EditorState.create({
      doc: file.text,
      extensions: [
        // Any `\r` left in the text is content, and is saved as it was.
        EditorState.lineSeparator.of("\n"),
        EditorView.clipboardInputFilter.of((text) => text.replace(/\r\n?/g, "\n")),
        EditorState.tabSize.of(4),
        indentUnit.of(indentOf(file.text)),
        lineNumbers(),
        highlightActiveLineGutter(),
        highlightActiveLine(),
        highlightSpecialChars(),
        drawSelection(),
        history(),
        indentOnInput(),
        bracketMatching(),
        highlightSelectionMatches(),
        search({ top: true }),
        phrases,
        language.of([]),
        syntaxHighlighting(colors),
        theme,
        keymap.of([
          { key: "Mod-s", run: () => (void save(), true) },
          ...searchKeymap,
          ...historyKeymap,
          ...defaultKeymap,
          indentWithTab,
        ]),
        EditorView.updateListener.of((update) => {
          if (update.docChanged || update.selectionSet) refresh();
          if (update.docChanged) say("");
        }),
      ],
    });
    if (view) view.setState(state);
    else view = new EditorView({ state, parent: holder });
    saved = state.doc;
    version = file.version;
    encoding.value = file.encoding;
    endings.textContent = file.crlf ? "CRLF" : /\r/.test(file.text) ? "混合换行" : "LF";
    refresh();
    view.focus();

    const found = languageFor(name, state.doc.line(1).text);
    kind.textContent = found?.name ?? "纯文本";
    void found?.load().then((support) => {
      if (view.dom.isConnected) view.dispatch({ effects: language.reconfigure(support) });
    });
  }

  async function write(expected: string | null) {
    const doc = view.state.doc;
    version = await api.writeText(hostId, path, {
      text: doc.toString(),
      encoding: file.encoding,
      bom: file.bom,
      crlf: file.crlf,
      expected,
      backup: backup.checked ? backupSuffix() : null,
    });
    // What was sent, not what may have been typed since.
    saved = doc;
  }

  async function save() {
    if (saving || !dirty()) return;
    saving = true;
    refresh();
    say("保存中…");
    try {
      try {
        await write(version);
      } catch (error) {
        if (String(error) !== CHANGED) throw error;
        const message = `${path}\n打开之后，服务器上的这个文件又被改过。覆盖会丢掉那次修改。`;
        if (!(await confirmDialog("文件已被改动", message, "覆盖"))) return say("未保存", "warn-text");
        await write(null);
      }
      say("已保存", "ok-text");
      log("ok", `${options.hostName} 已保存 ${path}`);
      options.onSaved();
    } catch (error) {
      say("保存失败", "error-text");
      log("error", `${options.hostName} 保存失败：${path}`);
      // In full: it may say where the content is now.
      alertDialog("保存失败", `${path}\n${error}`);
    } finally {
      saving = false;
      refresh();
      // Not while a message is waiting to be read.
      if (!note.classList.contains("error-text")) view.focus();
    }
  }

  const discard = () => confirmDialog("放弃修改", `${name} 有未保存的修改。`, "放弃");

  let closing = false;
  async function close() {
    if (saving || closing) return;
    closing = true;
    if (dirty() && !(await discard())) return void (closing = false);
    view.destroy();
    modal.close();
    busy = false;
  }

  /**
   * For the Escape key and the button in the header. The key closes the search
   * panel first; the button, which passes its click, means the editor.
   */
  function escape(click?: Event) {
    const panel = view.dom.querySelector<HTMLElement>(".cm-panels [name=close], .cm-panels .cm-dialog-close");
    if (panel && !click) panel.click();
    else void close();
  }

  encoding.onchange = async () => {
    const wanted = encoding.value as Charset;
    if (dirty() && !(await discard())) return void (encoding.value = file.encoding);
    try {
      file = await api.readText(hostId, path, wanted);
      show();
    } catch (error) {
      encoding.value = file.encoding;
      say(String(error), "error-text");
    }
  };

  // Also while the focus is in the bar below the text.
  modal.body.addEventListener("keydown", (event) => {
    if ((event.metaKey || event.ctrlKey) && event.key === "s" && !event.defaultPrevented) {
      event.preventDefault();
      void save();
    }
  });

  try {
    show();
  } catch (error) {
    // Left open, an empty window would keep every other file from opening.
    modal.close();
    busy = false;
    alertDialog("无法打开", `${name}\n${error}`);
  }
}
