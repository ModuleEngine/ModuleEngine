import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from check_doc_links import forbidden_target, violations, document_anchors


class DocumentationLinkTests(unittest.TestCase):
    def test_emphasis_and_literal_underscores_in_headings(self):
        self.assertEqual(document_anchors('# A _B_'), {'a-b'})
        self.assertEqual(document_anchors('# A __B__'), {'a-b'})
        self.assertEqual(document_anchors('# A snake_case and `_literal_`'), {'a-snake_case-and-_literal_'})

    def test_fenced_heading_inside_list_cannot_satisfy_a_fragment(self):
        text = '- ```md\n  # Hidden\n  ```\n\n[bad](#hidden)'
        anchors = document_anchors(text)
        self.assertNotIn('hidden', anchors)
        self.assertEqual(len(list(violations('a.md', text, {'a.md'}, {'a.md': anchors}))), 1)
    def test_fragments_include_explicit_ids_and_duplicate_heading_slugs(self):
        text = '<a id="explicit"></a>\n# Hello, *World*!\n# Hello, World!\n## Русский заголовок\n```md\n# Hidden\n```\n'
        anchors = document_anchors(text)
        self.assertTrue({"explicit", "hello-world", "hello-world-1", "русский-заголовок"} <= anchors)
        self.assertNotIn("hidden", anchors)
        tree = {"docs/a.md"}
        self.assertEqual(list(violations("docs/a.md", "[ok](#explicit)", tree, {"docs/a.md": anchors})), [])
        problem = list(violations("docs/a.md", "[bad](#missing)", tree, {"docs/a.md": anchors}))
        self.assertEqual(problem[0][2], "fragment missing from Git document")

    def test_local_path_resolution(self):
        doc = "docs/evidence/r24/README.md"
        tree = {"docs/hardware-tiers.md", "docs/evidence/work/example", "docs/evidence/r24/outputs/example"}
        for target in ["../../../outputs/report.json", "../../../%77ork/example",
                       "../../../work/../outputs/report", r"D:\local\scene.png",
                       "/home/user/log.txt", "file:///E:/GPU%20bench", r"\\server\share\image.png"]:
            with self.subTest(target=target):
                self.assertIsNotNone(forbidden_target(doc, target, tree))
        for target in ["../../hardware-tiers.md#r24-culling", "../work/example",
                       "./outputs/example", "https://example.com/work/report", "#local-anchor"]:
            with self.subTest(target=target):
                self.assertIsNone(forbidden_target(doc, target, tree))

    def test_link_forms_and_occurrences(self):
        after = r'''[duplicate](../work/kept)
![graph](<../outputs/capture with space.png>)
[benchmark]:
  ../work/new-run.json "Optional title"
<a href='../outputs/log.txt'>log</a>
<file:///C:/tmp/capture.png>
[balanced](reference(variant(v2))/../../work/output.json)
`[a literal](../work/inline)`
```md
[an example](../work/fenced)
```
'''
        problems = list(violations("docs/report.md", after, set()))
        self.assertEqual([line for line, _, _ in problems], [1, 2, 4, 5, 6, 7])

    def test_quoted_fence_does_not_check_example_or_hide_a_later_link(self):
        contents = '> ```md\n> [code](../work/example)\n\n[outside](../work/result)\n'
        problems = list(violations("docs/report.md", contents, set()))
        self.assertEqual([line for line, _, _ in problems], [4])

    def test_list_fence_does_not_check_example_or_hide_a_later_link(self):
        contents = '- ```md\n  [code](../work/example)\n  ```\n\n[outside](../work/result)\n'
        problems = list(violations("docs/report.md", contents, set()))
        self.assertEqual([line for line, _, _ in problems], [5])

    def test_committed_positive_and_negative_checks(self):
        checker = Path(__file__).resolve().with_name("check_doc_links.py")
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            git = ["git", "-c", "user.name=Doc Test", "-c", "user.email=test@example.com"]

            def run_git(*args):
                return subprocess.check_output([*git, *args], cwd=root).decode().strip()

            def commit(text):
                doc.write_text(text, encoding="utf-8")
                run_git("add", "docs/report.md")
                run_git("commit", "-qm", "Fixture update")

            def run_check():
                return subprocess.run([sys.executable, str(checker)],
                                      cwd=root, capture_output=True, text=True, check=False)

            run_git("init", "-q")
            doc = root / "docs/report.md"
            doc.parent.mkdir()
            good = '[evidence](report.md#result) and [docs](./) <a id="result"></a>\n'
            commit(good)
            self.assertEqual(run_check().returncode, 0)
            commit(good.replace("#result", "#absent"))
            self.assertEqual(run_check().returncode, 1)
            self.assertIn("fragment missing from Git document", run_check().stderr)
            (root / "outputs").mkdir()
            (root / "outputs/new").touch()
            (root / "docs/untracked.txt").touch()
            commit(good + "[new](../outputs/new)\n[drive](<E:/my files/capture.png>)\n"
                   '<a title="x > y" href="../work/html">HTML link</a>\n\n'
                   '> [Reference][ref]\n>\n> [ref]: ../work/quoted\n\n'
                   '- [item]: ../outputs/list\n  [Reference][item]\n[local](untracked.txt)\n')
            negative = run_check()
            self.assertEqual(negative.returncode, 1, negative.stderr)
            self.assertIn("docs/report.md:2: checkout-local artifacts", negative.stderr)
            self.assertIn("docs/report.md:3: absolute local path", negative.stderr)
            self.assertIn("docs/report.md:4: checkout-local artifacts: ../work/html", negative.stderr)
            self.assertIn("docs/report.md:8: checkout-local artifacts: ../work/quoted", negative.stderr)
            self.assertIn("docs/report.md:10: checkout-local artifacts: ../outputs/list", negative.stderr)
            self.assertIn("docs/report.md:12: path missing from Git tree: untracked.txt", negative.stderr)


if __name__ == "__main__":
    unittest.main()
