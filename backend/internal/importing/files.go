package importing

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"io"
	"os"
	"path"
	"path/filepath"
	"strings"
	"syscall"
)

func safePayloadPath(root, relative string) (string, error) {
	if !safeRelativePath(relative) {
		return "", fmt.Errorf("unsafe torrent payload path %q", relative)
	}
	root, err := filepath.Abs(root)
	if err != nil {
		return "", err
	}
	candidate := filepath.Join(root, filepath.FromSlash(relative))
	info, err := os.Lstat(candidate)
	if err != nil {
		return "", err
	}
	if info.Mode()&os.ModeSymlink != 0 || !info.Mode().IsRegular() {
		return "", fmt.Errorf("payload %q is not a regular file", relative)
	}
	realRoot, err := filepath.EvalSymlinks(root)
	if err != nil {
		return "", err
	}
	realCandidate, err := filepath.EvalSymlinks(candidate)
	if err != nil {
		return "", err
	}
	inside, err := filepath.Rel(realRoot, realCandidate)
	if err != nil || inside == ".." || strings.HasPrefix(inside, ".."+string(filepath.Separator)) || filepath.IsAbs(inside) {
		return "", fmt.Errorf("payload %q escapes the torrent root", relative)
	}
	return candidate, nil
}

func safeRelativePath(value string) bool {
	if value == "" || strings.ContainsRune(value, 0) || strings.Contains(value, `\`) || path.IsAbs(value) {
		return false
	}
	native := filepath.FromSlash(value)
	if filepath.IsAbs(native) || filepath.VolumeName(native) != "" {
		return false
	}
	cleaned := path.Clean(value)
	return cleaned == value && cleaned != "." && cleaned != ".." && !strings.HasPrefix(cleaned, "../")
}

func fileSHA256(ctx context.Context, filePath string, expectedLength int64) (string, error) {
	file, err := os.Open(filePath)
	if err != nil {
		return "", err
	}
	defer file.Close()
	info, err := file.Stat()
	if err != nil {
		return "", err
	}
	if !info.Mode().IsRegular() || info.Size() != expectedLength {
		return "", fmt.Errorf("payload size changed: got %d bytes, expected %d", info.Size(), expectedLength)
	}
	hash := sha256.New()
	buffer := make([]byte, 1<<20)
	for {
		if err := ctx.Err(); err != nil {
			return "", err
		}
		read, readErr := file.Read(buffer)
		if read > 0 {
			_, _ = hash.Write(buffer[:read])
		}
		if errors.Is(readErr, io.EOF) {
			break
		}
		if readErr != nil {
			return "", readErr
		}
	}
	return fmt.Sprintf("%x", hash.Sum(nil)), nil
}

func ensureDirectory(root, relative string) (string, error) {
	root, err := filepath.Abs(root)
	if err != nil {
		return "", err
	}
	if err := os.MkdirAll(root, 0o750); err != nil {
		return "", err
	}
	rootInfo, err := os.Lstat(root)
	if err != nil {
		return "", err
	}
	if rootInfo.Mode()&os.ModeSymlink != 0 || !rootInfo.IsDir() {
		return "", errors.New("library root must be a real directory, not a symlink")
	}
	current := root
	if relative == "" || relative == "." {
		return current, nil
	}
	if !safeRelativePath(filepath.ToSlash(relative)) {
		return "", fmt.Errorf("unsafe library directory %q", relative)
	}
	for _, segment := range strings.Split(filepath.ToSlash(relative), "/") {
		current = filepath.Join(current, segment)
		if err := os.Mkdir(current, 0o750); err != nil && !errors.Is(err, os.ErrExist) {
			return "", err
		}
		info, err := os.Lstat(current)
		if err != nil {
			return "", err
		}
		if info.Mode()&os.ModeSymlink != 0 || !info.IsDir() {
			return "", fmt.Errorf("library directory %q is not a real directory", current)
		}
	}
	return current, nil
}

func ensureHardlink(source, destination string, link func(string, string) error) (bool, error) {
	sourceInfo, err := os.Stat(source)
	if err != nil {
		return false, err
	}
	if !sourceInfo.Mode().IsRegular() {
		return false, fmt.Errorf("source %q is not a regular file", source)
	}
	if destinationInfo, err := os.Lstat(destination); err == nil {
		if destinationInfo.Mode()&os.ModeSymlink != 0 || !destinationInfo.Mode().IsRegular() {
			return false, fmt.Errorf("library collision at %q", destination)
		}
		if os.SameFile(sourceInfo, destinationInfo) {
			return false, nil
		}
		return false, fmt.Errorf("library collision at %q", destination)
	} else if !errors.Is(err, os.ErrNotExist) {
		return false, err
	}
	if err := link(source, destination); err != nil {
		if errors.Is(err, syscall.EXDEV) {
			return false, errors.New("torrent and library paths are on different filesystems; hardlink import requires one filesystem")
		}
		return false, err
	}
	destinationInfo, err := os.Lstat(destination)
	if err != nil {
		return true, err
	}
	if destinationInfo.Mode()&os.ModeSymlink != 0 || !destinationInfo.Mode().IsRegular() || !os.SameFile(sourceInfo, destinationInfo) {
		return true, fmt.Errorf("hardlink verification failed for %q", destination)
	}
	return true, nil
}

func removeCreatedLinks(paths []string) {
	for index := len(paths) - 1; index >= 0; index-- {
		_ = os.Remove(paths[index])
	}
}
