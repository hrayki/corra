import { test } from 'node:test'
import assert from 'node:assert/strict'
import { parseDiff } from '../src/lib/diff.ts'

const git = String.raw`diff --git "a/caf\303\251.md" "b/caf\303\251.md"
index 7898192..6178079 100644
--- "a/caf\303\251.md"
+++ "b/caf\303\251.md"
@@ -1 +1 @@
-a
+b
diff --git a/plain name.txt "b/na\303\257ve name.txt"
similarity index 100%
rename from plain name.txt
rename to "na\303\257ve name.txt"
diff --git "a/say \"hi\".txt" "b/say \"hi\".txt"
new file mode 100644
index 0000000..3e75765
--- /dev/null
+++ "b/say \"hi\".txt"	
@@ -0,0 +1 @@
+new
diff --git a/src/main.rs b/src/main.rs
index 1111111..2222222 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,2 +1,2 @@
 fn main() {
-    old();
+    new();
`

test('file names git quotes read as the names on disk', () => {
  const files = parseDiff(git)
  assert.deepEqual(
    files.map((f) => [f.path, f.oldPath, f.status, f.added, f.removed]),
    [
      ['café.md', undefined, 'modified', 1, 1],
      ['naïve name.txt', 'plain name.txt', 'renamed', 0, 0],
      ['say "hi".txt', undefined, 'added', 1, 0],
      ['src/main.rs', undefined, 'modified', 1, 1],
    ],
  )
})

const changes = `diff --git a/img.png b/img.png
index bccac03..46b8f05 100644
Binary files a/img.png and b/img.png differ
diff --git a/main.rs b/main.rs
index ff8195d..661f0e9 100644
--- a/main.rs
+++ b/main.rs
@@ -5,6 +5,7 @@ fn main() {
     let d = 4;
     let e = 5;
     let f = 6;
-    let g = 7;
+    let g = 70;
+    let h = 8;
     println!("{a}");
 }
diff --git a/old.txt b/old.txt
deleted file mode 100644
index 286c5f5..0000000
--- a/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-gone
diff --git a/tail.txt b/tail.txt
index d514c78..2e2d393 100644
--- a/tail.txt
+++ b/tail.txt
@@ -1 +1,2 @@
-no end
\\ No newline at end of file
+no end
+now ends
`

test('a diff git printed reads as binary, deleted and changed files with their line numbers', () => {
  const [img, main, old, tail] = parseDiff(changes)
  assert.deepEqual([img.path, img.status, img.binary, img.hunks], ['img.png', 'modified', true, []])
  assert.equal(main.hunks[0].header, 'fn main() {')
  assert.deepEqual(
    main.hunks[0].lines.map((l) => [l.kind, l.old ?? null, l.new ?? null, l.text]),
    [
      [' ', 5, 5, '    let d = 4;'],
      [' ', 6, 6, '    let e = 5;'],
      [' ', 7, 7, '    let f = 6;'],
      ['-', 8, null, '    let g = 7;'],
      ['+', null, 8, '    let g = 70;'],
      ['+', null, 9, '    let h = 8;'],
      [' ', 9, 10, '    println!("{a}");'],
      [' ', 10, 11, '}'],
    ],
  )
  assert.deepEqual([old.path, old.status, old.added, old.removed], ['old.txt', 'deleted', 0, 1])
  assert.deepEqual(
    tail.hunks[0].lines.map((l) => [l.kind, l.text]),
    [
      ['-', 'no end'],
      ['+', 'no end'],
      ['+', 'now ends'],
    ],
  )
})
