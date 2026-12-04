#!/usr/bin/env python3
"""Writes src/icons.rs from an unpacked lucide-static package.

    curl -sO https://registry.npmjs.org/lucide-static/-/lucide-static-VERSION.tgz
    tar xzf lucide-static-VERSION.tgz
    python3 lucide/generate.py package

What it reads is the package's icon-nodes.json: each icon's name and the
shapes it is drawn with, which become one constant each, the shapes as the
SVG they are inside the icon's <svg>. Lucide's deprecated names (the files
in icons/ that icon-nodes.json does not name) are left out. Their colour
is written as black, which `symbolic` paints over.
"""

import json
import os
import sys
from xml.sax.saxutils import quoteattr

ATTRS = {
    "path": ["d"],
    "circle": ["cx", "cy", "r"],
    "ellipse": ["cx", "cy", "rx", "ry"],
    "rect": ["x", "y", "width", "height", "rx", "ry"],
    "line": ["x1", "y1", "x2", "y2"],
    "polyline": ["points"],
    "polygon": ["points"],
}


def shape(tag, attrs):
    known = ATTRS[tag] + ["fill"]
    unknown = set(attrs) - set(known)
    if unknown:
        sys.exit(f"{tag} has attributes this does not know: {sorted(unknown)}")
    out = [tag]
    for name in known:
        if name in attrs:
            value = attrs[name]
            if value == "currentColor":
                value = "black"
            out.append(f"{name}={quoteattr(value)}")
    return "<" + " ".join(out) + "/>"


def main(package):
    with open(os.path.join(package, "package.json")) as f:
        version = json.load(f)["version"]
    with open(os.path.join(package, "icon-nodes.json")) as f:
        nodes = json.load(f)
    names = sorted(nodes)
    lines = [
        f"// Written by generate.py from lucide-static {version}; not to be edited.",
        "",
        "use crate::Icon;",
        "",
        f'/// The version of Lucide these are.',
        f'pub const VERSION: &str = "{version}";',
        "",
    ]
    for name in names:
        body = "".join(shape(tag, attrs) for tag, attrs in nodes[name])
        const = name.upper().replace("-", "_")
        lines.append(f"/// `{name}`")
        lines.append(f'pub const {const}: Icon = Icon::new("{name}", r#"{body}"#);')
    lines += [
        "",
        "/// Every icon, by name, for `Icon::named`.",
        '#[cfg(any(test, feature = "names"))]',
        "pub(crate) const ALL: &[Icon] = &[",
    ]
    lines += [f"    {name.upper().replace('-', '_')}," for name in names]
    lines += ["];", ""]
    here = os.path.dirname(os.path.abspath(__file__))
    with open(os.path.join(here, "src", "icons.rs"), "w") as f:
        f.write("\n".join(lines))
    print(f"{len(names)} icons of Lucide {version}")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: generate.py PACKAGE_DIR")
    main(sys.argv[1])
