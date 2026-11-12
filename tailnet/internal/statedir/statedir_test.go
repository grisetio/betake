package statedir

import (
	"os"
	"path/filepath"
	"testing"
)

func base(t *testing.T) string {
	t.Helper()
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	return dir
}

func TestPrepareCreatesOwnerOnlyDirectory(t *testing.T) {
	path, err := Prepare(filepath.Join(base(t), "tailnet"))
	if err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode().Perm() != 0o700 {
		t.Fatalf("mode = %04o", info.Mode().Perm())
	}
}

func TestCheckRefusesStateOpenToOthers(t *testing.T) {
	for _, mode := range []os.FileMode{0o750, 0o705, 0o755} {
		path := filepath.Join(base(t), "tailnet")
		if err := os.Mkdir(path, 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.Chmod(path, mode); err != nil {
			t.Fatal(err)
		}
		if err := Check(path); err == nil {
			t.Fatalf("Check accepted mode %04o", mode)
		}
	}
}

func TestCheckRefusesWritableParent(t *testing.T) {
	parent := filepath.Join(base(t), "shared")
	if err := os.Mkdir(parent, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(parent, 0o777); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(parent, "tailnet")
	if err := os.Mkdir(path, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := Check(path); err == nil {
		t.Fatal("Check accepted a parent writable by others")
	}
}

func TestPrepareChecksThroughSymlinks(t *testing.T) {
	root := base(t)
	target := filepath.Join(root, "real")
	if err := os.Mkdir(target, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(target, 0o755); err != nil {
		t.Fatal(err)
	}
	link := filepath.Join(root, "link")
	if err := os.Symlink(target, link); err != nil {
		t.Fatal(err)
	}
	if _, err := Prepare(link); err == nil {
		t.Fatal("Prepare accepted a symlink to a directory open to others")
	}
}

func TestCheckRefusesStickyParentOwnedByUser(t *testing.T) {
	parent := filepath.Join(base(t), "sticky")
	if err := os.Mkdir(parent, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(parent, 0o777|os.ModeSticky); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(parent, "tailnet")
	if err := os.Mkdir(path, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := Check(path); err == nil {
		t.Fatal("Check accepted a world-writable sticky parent not owned by root")
	}
}
