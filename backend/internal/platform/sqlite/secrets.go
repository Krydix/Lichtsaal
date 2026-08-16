package sqlite

import (
	"crypto/aes"
	"crypto/cipher"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"fmt"
	"io"
	"os"
	"strings"
)

const encryptedValuePrefix = "enc:v1:"

type secretBox struct {
	aead cipher.AEAD
}

func openSecretBox(dataSource string) (*secretBox, error) {
	key, err := loadOrCreateKey(dataSource + ".key")
	if err != nil {
		return nil, err
	}
	block, err := aes.NewCipher(key)
	if err != nil {
		return nil, fmt.Errorf("create secret cipher: %w", err)
	}
	aead, err := cipher.NewGCM(block)
	if err != nil {
		return nil, fmt.Errorf("create secret AEAD: %w", err)
	}
	return &secretBox{aead: aead}, nil
}

func loadOrCreateKey(path string) ([]byte, error) {
	key, err := os.ReadFile(path)
	if err == nil {
		if len(key) != 32 {
			return nil, fmt.Errorf("secret key file %q must contain exactly 32 bytes", path)
		}
		if err := os.Chmod(path, 0o600); err != nil {
			return nil, fmt.Errorf("secure secret key file: %w", err)
		}
		return key, nil
	}
	if !errors.Is(err, os.ErrNotExist) {
		return nil, fmt.Errorf("read secret key file: %w", err)
	}
	key = make([]byte, 32)
	if _, err := io.ReadFull(rand.Reader, key); err != nil {
		return nil, fmt.Errorf("generate secret key: %w", err)
	}
	file, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if errors.Is(err, os.ErrExist) {
		return loadOrCreateKey(path)
	}
	if err != nil {
		return nil, fmt.Errorf("create secret key file: %w", err)
	}
	if _, err := file.Write(key); err != nil {
		_ = file.Close()
		_ = os.Remove(path)
		return nil, fmt.Errorf("write secret key file: %w", err)
	}
	if err := file.Close(); err != nil {
		_ = os.Remove(path)
		return nil, fmt.Errorf("close secret key file: %w", err)
	}
	return key, nil
}

func (box *secretBox) seal(purpose, value string) (string, error) {
	if value == "" {
		return "", nil
	}
	nonce := make([]byte, box.aead.NonceSize())
	if _, err := io.ReadFull(rand.Reader, nonce); err != nil {
		return "", fmt.Errorf("generate secret nonce: %w", err)
	}
	sealed := box.aead.Seal(nonce, nonce, []byte(value), []byte(purpose))
	return encryptedValuePrefix + base64.RawURLEncoding.EncodeToString(sealed), nil
}

func (box *secretBox) open(purpose, value string) (string, error) {
	if value == "" || !strings.HasPrefix(value, encryptedValuePrefix) {
		// Plain values are accepted for migration from versions that predate the
		// encrypted store. Every subsequent write replaces them with ciphertext.
		return value, nil
	}
	encoded := strings.TrimPrefix(value, encryptedValuePrefix)
	sealed, err := base64.RawURLEncoding.DecodeString(encoded)
	if err != nil || len(sealed) < box.aead.NonceSize() {
		return "", errors.New("stored secret is malformed")
	}
	nonce, ciphertext := sealed[:box.aead.NonceSize()], sealed[box.aead.NonceSize():]
	plain, err := box.aead.Open(nil, nonce, ciphertext, []byte(purpose))
	if err != nil {
		return "", errors.New("stored secret could not be decrypted")
	}
	return string(plain), nil
}
