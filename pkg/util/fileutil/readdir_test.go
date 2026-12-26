package fileutil

import (
	"os"
	"path/filepath"
	"testing"
)

func TestReadDirRecursiveUsesSlashes(t *testing.T) {
	dir := t.TempDir()
	if err := os.MkdirAll(filepath.Join(dir, "static", "more"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "static", "more", "a.png"), []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	result, err := ReadDirRecursive(dir, 100)
	if err != nil {
		t.Fatal(err)
	}
	found := map[string]bool{}
	for _, entry := range result.Entries {
		found[entry.Name] = true
	}
	for _, name := range []string{"static", "static/more", "static/more/a.png"} {
		if !found[name] {
			t.Errorf("%q is not in %v", name, found)
		}
	}
}
