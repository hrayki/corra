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
