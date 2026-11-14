package statedir

import (
	"os"
	"path/filepath"
	"testing"
)

func TestNameIsEmptyUntilSetAndOwnerOnly(t *testing.T) {
	dir := base(t)
	if name, err := Name(dir); err != nil || name != "" {
		t.Fatalf("Name = %q, %v", name, err)
	}
	for _, want := range []string{"screen", "lamp"} {
		if err := SetName(dir, want); err != nil {
			t.Fatal(err)
		}
		if name, err := Name(dir); err != nil || name != want {
			t.Fatalf("Name = %q, %v, want %q", name, err, want)
		}
	}
	info, err := os.Stat(filepath.Join(dir, nameFile))
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode().Perm() != 0o600 {
		t.Fatalf("mode %v", info.Mode().Perm())
	}
	entries, _ := os.ReadDir(dir)
	if len(entries) != 1 {
		t.Fatalf("left %v", entries)
	}
}
