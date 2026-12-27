import glob, html, json, os, re, subprocess

run = lambda *a: subprocess.run(a, capture_output=True, check=True, encoding="utf8").stdout
target = "x86_64-pc-windows-msvc"
used = {tuple(x.split()[:2]) for x in run("cargo", "tree", "--offline", "-e", "normal", "--target", target, "--prefix", "none").splitlines() if x}
packages = [p for p in json.loads(run("cargo", "metadata", "--offline", "--format-version", "1"))["packages"] if p["source"] and (p["name"], "v" + p["version"]) in used]
read = lambda path: open(path, encoding="utf8", errors="replace").read().replace("\r\n", "\n").strip("\n")
here = {p["name"]: os.path.dirname(p["manifest_path"]) for p in packages}

def files(folder):
    return sorted(f for f in glob.glob(folder + "/*") if os.path.isfile(f) and re.search("LICEN[CS]E|COPYING|NOTICE", os.path.basename(f).upper()))

apache = read(next(f for f in files(here["windows"]) if "apache" in f.lower()))
boost = read(files(here["error-code"])[0])
chromium = """Parts of AccessKit are derived from Chromium.
Copyright 2017-2021 The Chromium Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

   * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
   * Neither the name of Google LLC nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE."""

texts = {}
def add(name, text):
    texts.setdefault(re.sub(r"\s+", " ", text), (text, []))[1].append(name)

for p in sorted(packages, key=lambda p: p["name"]):
    name = f'{p["name"]} {p["version"]}'
    found = files(here[p["name"]])
    kind = p["license"]
    if found and "AND" not in kind:
        mit = [f for f in found if "MIT" in os.path.basename(f).upper()] if "MIT" in kind else []
        notice = [f for f in found if "NOTICE" in os.path.basename(f).upper()]
        found = notice + (mit or [f for f in found if f not in notice])
    for f in found:
        add(name, read(f))
    if not found:
        assert "Apache-2.0" in kind or kind == "BSL-1.0", (name, kind)
        who = ", ".join(re.sub(r"\s*<.*?>", "", a) for a in p["authors"])
        add(f"{name} ({who})", apache if "Apache-2.0" in kind else boost)
    for f in sorted(glob.glob(here[p["name"]] + "/fonts/*.txt")):
        add(f"{name}, {os.path.basename(f)}", read(f))
    if p["name"].startswith("accesskit"):
        add(name, chromium)

library = read(os.path.join(run("rustc", "--print", "sysroot").strip(), "share/doc/rust/COPYRIGHT-library.html"))
library = re.sub(r"(?s)<(style|script|head).*?</\1>", "", library)
seen = {}
def once(m):
    key = re.sub(r"\s+", " ", m[1])
    if len(key) < 300:
        return m[0]
    if key in seen:
        return f"\n[Same text as number {seen[key]} above]\n"
    seen[key] = len(seen) + 1
    return f"\n[Text number {seen[key]}]\n{m[1]}\n"
library = re.sub(r"(?s)<pre>(.*?)</pre>", once, library)
library = re.sub(r"\n\s*\n\s*(\n\s*)+", "\n\n", html.unescape(re.sub(r"<[^>]+>", "", library))).strip()
add("Rust standard library", library)

out = ["Magnesium uses the open-source software listed below. Thank you to its authors.", ""]
for text, names in texts.values():
    out += ["=" * 80, *names, "=" * 80, "", text, ""]
open("LICENSES.txt", "w", encoding="utf-8-sig", newline="\r\n").write("\n".join(out))
print(len(packages), "packages,", len(texts), "texts")
