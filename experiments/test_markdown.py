"""Check local inline links and heading fragments without network access."""

import re
import subprocess
import unittest
from pathlib import Path
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]


class MarkdownLinks(unittest.TestCase):
    def test_tracked_links(self):
        if not (ROOT / ".git").exists():
            self.skipTest("requires a git checkout")
        files = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT, text=True)
        tracked = {ROOT / name for name in files.split("\0") if name}
        directories = {
            parent
            for f in tracked
            for parent in f.parents
            if parent == ROOT or ROOT in parent.parents
        }
        for page in sorted(tracked):
            if page.suffix != ".md":
                continue
            for href in re.findall(r"\]\(([^)]+)\)", page.read_text()):
                link = urlsplit(href)
                if link.scheme or link.netloc:
                    continue
                with self.subTest(page=page.relative_to(ROOT), href=href):
                    target = (
                        (page.parent / unquote(link.path)).resolve()
                        if link.path
                        else page
                    )
                    self.assertTrue(
                        target in tracked or target in directories,
                        "link target missing from git",
                    )
                    if link.fragment and target.suffix == ".md":
                        headings = re.findall(
                            r"^#{1,6} +(.+)$", target.read_text(), re.M
                        )
                        slugs = [
                            re.sub(r"[^\w -]", "", h.lower()).replace(" ", "-")
                            for h in headings
                        ]
                        self.assertIn(unquote(link.fragment), slugs)
