"""Check relative documentation paths against the committed Git tree."""

import html
from html.parser import HTMLParser
from io import BytesIO
import posixpath
import re
import subprocess
import sys
import unicodedata
from urllib.parse import unquote


FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})(.*)$")
QUOTE = re.compile(r"^ {0,3}>[ \t]?")
LIST_MARKER = r" {0,3}(?:[-+*]|[0-9]{1,9}[.)])[ \t]{1,4}"
LIST_PREFIX = re.compile(rf"^(?:{LIST_MARKER})+")
INLINE_CODE = re.compile(r"(?<![\\`])(`+)(?!`)[\s\S]*?(?<!`)\1(?!`)")
ANGLE_DESTINATION = re.compile(r"<((?:\\.|[^<>\n])*?)>")
MARKDOWN_LINK = re.compile(
    rf"(?<!\\)\]\([ \t\n]*|^(?:{LIST_MARKER})* {{0,3}}\[[^\]\n]+\]:[ \t]*(?:\n[ \t]*)?",
    re.M,
)
HTML_TARGETS = {
    "a": {"href"}, "area": {"href"}, "link": {"href"}, "img": {"src"},
    "audio": {"src"}, "video": {"src", "poster"}, "source": {"src"},
    "iframe": {"src"}, "object": {"data"},
}
FILE_AUTOLINK = re.compile(r"<(file:[^<>\s]+)>", re.I)
DOC_TYPES = (".md", ".markdown", ".html", ".htm")


def blank(match):
    return re.sub(r"[^\n]", " ", match.group())


class HtmlLinks(HTMLParser):
    def __init__(self):
        super().__init__()
        self.targets = []

    def handle_starttag(self, tag, attrs):
        attributes = HTML_TARGETS.get(tag)
        if attributes:
            self.targets.extend((self.getpos()[0], value) for name, value in attrs
                                if name in attributes and value)


def markdown_destination(document, start):
    if document[start:start + 1] == "<":
        match = ANGLE_DESTINATION.match(document, start)
        return match[1] if match else None
    depth = 0
    end = start
    while end < len(document):
        char = document[end]
        if char.isspace() or (char == ")" and depth == 0):
            break
        if char == "\\" and document[end + 1:end + 2] in {"(", ")", "\\"}:
            end += 2
            continue
        if char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
        end += 1
    if depth == 0 and end > start:
        return document[start:end]
    return None


def markdown_visible(document):
    lines = []
    fence = ""
    fence_quote_level = 0
    fence_list_indent = 0
    for line in document.splitlines(keepends=True):
        quote_level = 0
        while (quote := QUOTE.match(line)) is not None:
            quote_level += 1
            line = line[quote.end():]
        indent = len(line) - len(line.lstrip(" \t"))
        if fence and (quote_level < fence_quote_level
                      or (line.strip() and indent < fence_list_indent)):
            fence = ""
        if fence:
            marker = FENCE.match(line[fence_list_indent:])
            lines.append(re.sub(r"[^\n]", " ", line))
            if (marker and quote_level == fence_quote_level
                    and marker[1].startswith(fence) and not marker[2].strip()):
                fence = ""
            continue
        prefix = LIST_PREFIX.match(line)
        list_indent = prefix.end() if prefix else 0
        marker = FENCE.match(line[list_indent:])
        if marker:
            fence, fence_quote_level, fence_list_indent = marker[1], quote_level, list_indent
            line = re.sub(r"[^\n]", " ", line)
        lines.append(line)
    return "".join(lines)


def link_targets(document, markdown=True):
    """Yield line numbers and destinations, keeping code samples out of the scan."""
    document = re.sub(r"<!--.*?-->", blank, document, flags=re.S)
    if markdown:
        document = INLINE_CODE.sub(blank, markdown_visible(document))
        for link in MARKDOWN_LINK.finditer(document):
            dest = markdown_destination(document, link.end())
            if dest:
                yield document.count("\n", 0, link.end()) + 1, dest
    parser = HtmlLinks()
    parser.feed(document)
    parser.close()
    yield from parser.targets
    for link in FILE_AUTOLINK.finditer(document):
        yield document.count("\n", 0, link.start()) + 1, link[1]


def forbidden_target(doc, target, tree):
    target = html.unescape(target).strip()
    path = unquote(re.split(r"[#?]", target, maxsplit=1)[0]).replace("\\", "/")
    if re.match(r"^(?:file:|[a-z]:|/|~/)", path, re.I):
        return "absolute local path"
    if not path or re.match(r"^[a-z][a-z0-9+.-]*:", path, re.I):
        return None
    destination = posixpath.normpath(posixpath.join(posixpath.dirname(doc), path))
    if destination.split("/", 1)[0].lower() in {"work", "outputs"}:
        return "checkout-local artifacts"
    if destination not in tree:
        return "path missing from Git tree"
    return None


class AnchorIds(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = set()

    def handle_starttag(self, tag, attrs):
        self.ids.update(value for key, value in attrs
                        if value and (key == "id" or (tag == "a" and key == "name")))


def document_anchors(document, markdown=True):
    """Collect explicit IDs and GitHub heading IDs outside fenced examples."""
    clean = re.sub(r"<!--.*?-->", "", document, flags=re.S)
    if markdown:
        clean = markdown_visible(clean)
    parser = AnchorIds()
    parser.feed(clean)
    result = parser.ids
    if not markdown:
        return result
    used = set()
    source = clean.splitlines()
    for index, line in enumerate(source):
        heading = re.match(r"^ {0,3}#{1,6}[ \t]+(.+?)\s*#*\s*$", line)
        text = heading[1] if heading else None
        if text is None and index + 1 < len(source) and line.strip():
            if re.fullmatch(r" {0,3}(?:=+|-+)[ \t]*", source[index + 1]):
                text = line.strip()
        if text is None:
            continue
        text = re.sub(r"<[^>]+>", "", text)
        text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", text)
        code_spans = []
        def retain_code(match):
            code_spans.append(match.group().strip("`"))
            return f"\x00{len(code_spans) - 1}\x00"
        text = INLINE_CODE.sub(retain_code, text)
        text = re.sub(r"(?<!\w)(_+)(?=\S)(.+?)(?<=\S)\1(?!\w)", r"\2", text)
        for index, value in enumerate(code_spans):
            text = text.replace(f"\x00{index}\x00", value)
        text = html.unescape(text).lower().strip()
        slug = "".join(char for char in text
                       if char in "-_ " or unicodedata.category(char)[0] in "LN").replace(" ", "-")
        suffix, candidate = 0, slug
        while candidate in used:
            suffix += 1
            candidate = f"{slug}-{suffix}"
        used.add(candidate)
        result.add(candidate)
    return result


def violations(doc, contents, tree, anchors=None):
    markdown = doc.lower().endswith((".md", ".markdown"))
    for line, target in sorted(link_targets(contents, markdown)):
        reason = forbidden_target(doc, target, tree)
        if reason:
            yield line, target, reason
            continue
        if anchors is not None and "#" in target:
            local, fragment = html.unescape(target).split("#", 1)
            if re.match(r"^[a-z][a-z0-9+.-]*:", local, re.I):
                continue
            path = unquote(local.split("?", 1)[0])
            destination = posixpath.normpath(posixpath.join(posixpath.dirname(doc), path)) if path else doc
            if fragment and destination in anchors and unquote(fragment) not in anchors[destination]:
                yield line, target, "fragment missing from Git document"


def committed_documents():
    """Read trees and blobs directly so local files cannot satisfy links."""
    listing = subprocess.check_output(["git", "ls-tree", "-r", "-t", "-z", "HEAD"])
    paths = {"."}
    docs = []
    for entry in listing.rstrip(b"\0").split(b"\0"):
        metadata, raw_path = entry.split(b"\t", 1)
        path = raw_path.decode("utf-8")
        mode, kind, oid = metadata.split()
        paths.add(path)
        if kind == b"blob" and mode in (b"100644", b"100755") and (path.lower().endswith(DOC_TYPES[:2]) or (
            path.startswith("docs/") and path.lower().endswith(DOC_TYPES[2:]))):
            docs.append((path, oid))
    batch = BytesIO(subprocess.check_output(
        ["git", "cat-file", "--batch"], input=b"".join(oid + b"\n" for _, oid in docs)
    ))
    for path, expected_oid in docs:
        oid, kind, size = batch.readline().split()
        if oid != expected_oid or kind != b"blob":
            raise ValueError(f"Unexpected Git object for {path}")
        contents = batch.read(int(size)).decode("utf-8")
        if batch.read(1) != b"\n":
            raise ValueError(f"Unexpected Git blob boundary for {path}")
        yield path, contents, paths


def main():
    failed = False
    try:
        documents = list(committed_documents())
        anchors = {doc: document_anchors(contents, doc.lower().endswith(DOC_TYPES[:2]))
                   for doc, contents, _ in documents}
        for doc, contents, paths in documents:
            for line, target, reason in violations(doc, contents, paths, anchors):
                print(f"{doc}:{line}: {reason}: {target}", file=sys.stderr)
                failed = True
    except (subprocess.CalledProcessError, ValueError) as error:
        print(f"Cannot check documentation links: {error}", file=sys.stderr)
        return 2
    if not failed:
        print("Documentation paths and fragments resolve in the committed Git tree.")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
