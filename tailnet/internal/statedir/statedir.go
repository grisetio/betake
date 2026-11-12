package statedir

import (
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"syscall"
)

func Prepare(path string) (string, error) {
	absolute, err := filepath.Abs(path)
	if err != nil {
		return "", err
	}
	if err := os.MkdirAll(absolute, 0o700); err != nil {
		return "", err
	}
	resolved, err := filepath.EvalSymlinks(absolute)
	if err != nil {
		return "", err
	}
	return resolved, Check(resolved)
}

func Check(path string) error {
	uid := uint32(os.Getuid())
	info, err := os.Lstat(path)
	if err != nil {
		return err
	}
	if !info.IsDir() {
		return fmt.Errorf("state %s is not a directory", path)
	}
	if owner(info) != uid {
		return fmt.Errorf("state %s is not owned by this user", path)
	}
	if info.Mode().Perm()&0o077 != 0 {
		return fmt.Errorf("state %s is open to group or others (mode %04o); it must be 0700", path, info.Mode().Perm())
	}
	for dir := filepath.Dir(path); ; dir = filepath.Dir(dir) {
		info, err := os.Lstat(dir)
		if err != nil {
			return err
		}
		id := owner(info)
		if id != uid && id != 0 {
			return fmt.Errorf("parent %s of the state is owned by another user", dir)
		}
		if info.Mode().Perm()&0o022 != 0 && (id != 0 || info.Mode()&fs.ModeSticky == 0) {
			return fmt.Errorf("parent %s of the state is writable by group or others", dir)
		}
		if dir == filepath.Dir(dir) {
			return nil
		}
	}
}

func owner(info fs.FileInfo) uint32 {
	return info.Sys().(*syscall.Stat_t).Uid
}
