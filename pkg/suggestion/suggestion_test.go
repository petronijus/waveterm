package suggestion

import (
	"context"
	"path/filepath"
	"testing"

	"github.com/wavetermdev/waveterm/pkg/wavebase"
)

func TestResolveFileQueryTakesForwardSlashes(t *testing.T) {
	home := wavebase.GetHomeDir()
	cwd := t.TempDir()
	for _, test := range []struct{ query, dir, term string }{
		{"~/wo", home, "wo"},
		{"~/", home, ""},
		{"~/a/b", filepath.Join(home, "a"), "b"},
		{"a/b", filepath.Join(cwd, "a"), "b"},
		{"a/", filepath.Join(cwd, "a"), ""},
		{"b", cwd, "b"},
	} {
		dir, _, term, err := resolveFileQuery(cwd, test.query)
		if err != nil || dir != test.dir || term != test.term {
			t.Errorf("%q is %q in %q (%v), not %q in %q", test.query, term, dir, err, test.term, test.dir)
		}
	}
}

func TestListDirectoryOfAnEmptyOne(t *testing.T) {
	entries, err := listDirectory(context.Background(), "test", t.TempDir(), 100)
	if err != nil {
		t.Fatal(err)
	}
	var names []string
	for entry := range entries {
		names = append(names, entry.Entry.Name())
	}
	if len(names) != 1 || names[0] != ".." {
		t.Errorf("only the parent should be there, not %v", names)
	}
}
