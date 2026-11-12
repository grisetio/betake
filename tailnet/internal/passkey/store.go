package passkey

import (
	"bytes"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"syscall"
	"time"

	"github.com/go-webauthn/webauthn/protocol"
	"github.com/go-webauthn/webauthn/webauthn"

	"live-web/tailnet/internal/statedir"
)

const (
	storeName       = "passkeys.json"
	storeLockName   = "passkeys.lock"
	userHandleBytes = 32
	storeVersion    = 1
)

var ErrUnknownCredential = errors.New("no registered passkey has this ID")

type Entry struct {
	ID             []byte    `json:"id"`
	PublicKey      []byte    `json:"public_key"`
	Format         string    `json:"attestation_format"`
	AAGUID         []byte    `json:"aaguid"`
	SignCount      uint32    `json:"sign_count"`
	BackupEligible bool      `json:"backup_eligible"`
	BackupState    bool      `json:"backup_state"`
	Transports     []string  `json:"transports,omitempty"`
	Label          string    `json:"label"`
	Added          time.Time `json:"added"`
}

func (e Entry) Provider() string {
	return providerName(e.AAGUID)
}

func (e Entry) credential() webauthn.Credential {
	transports := make([]protocol.AuthenticatorTransport, len(e.Transports))
	for i, transport := range e.Transports {
		transports[i] = protocol.AuthenticatorTransport(transport)
	}
	return webauthn.Credential{
		ID:                e.ID,
		PublicKey:         e.PublicKey,
		AttestationFormat: e.Format,
		Transport:         transports,
		Flags: webauthn.CredentialFlags{
			UserPresent:    true,
			UserVerified:   true,
			BackupEligible: e.BackupEligible,
			BackupState:    e.BackupState,
		},
		Authenticator: webauthn.Authenticator{AAGUID: e.AAGUID, SignCount: e.SignCount},
	}
}

func entryFrom(credential *webauthn.Credential, label string, added time.Time) Entry {
	transports := make([]string, len(credential.Transport))
	for i, transport := range credential.Transport {
		transports[i] = string(transport)
	}
	return Entry{
		ID:             credential.ID,
		PublicKey:      credential.PublicKey,
		Format:         credential.AttestationFormat,
		AAGUID:         credential.Authenticator.AAGUID,
		SignCount:      credential.Authenticator.SignCount,
		BackupEligible: credential.Flags.BackupEligible,
		BackupState:    credential.Flags.BackupState,
		Transports:     transports,
		Label:          label,
		Added:          added.UTC(),
	}
}

type Record struct {
	Version     int     `json:"version"`
	RPID        string  `json:"rp_id"`
	UserHandle  []byte  `json:"user_handle"`
	Credentials []Entry `json:"credentials"`
}

func (r Record) find(id []byte) (Entry, bool) {
	for _, entry := range r.Credentials {
		if bytes.Equal(entry.ID, id) {
			return entry, true
		}
	}
	return Entry{}, false
}

type Store struct {
	dir  string
	rpID string
}

func OpenStore(dir, rpID string) (*Store, error) {
	if rpID == "" {
		return nil, errors.New("a passkey store needs the relying party ID")
	}
	if err := statedir.Check(dir); err != nil {
		return nil, err
	}
	return &Store{dir: dir, rpID: rpID}, nil
}

func (s *Store) path() string { return filepath.Join(s.dir, storeName) }

func (s *Store) Load() (Record, error) {
	return s.read()
}

func (s *Store) Stale() (string, bool, error) {
	record, err := s.readRaw()
	if err != nil || record == nil {
		return "", false, err
	}
	return record.RPID, record.RPID != s.rpID && len(record.Credentials) > 0, nil
}

func (s *Store) empty() Record {
	return Record{Version: storeVersion, RPID: s.rpID}
}

func (s *Store) readRaw() (*Record, error) {
	file, err := os.OpenFile(s.path(), os.O_RDONLY|syscall.O_NOFOLLOW, 0)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	defer file.Close()
	info, err := file.Stat()
	if err != nil {
		return nil, err
	}
	if info.Mode().Perm()&0o077 != 0 || !info.Mode().IsRegular() {
		return nil, fmt.Errorf("passkey store %s must be a regular file closed to group and others", s.path())
	}
	var record Record
	if err := json.NewDecoder(file).Decode(&record); err != nil {
		return nil, fmt.Errorf("passkey store %s is unreadable: %w", s.path(), err)
	}
	if record.Version != storeVersion {
		return nil, fmt.Errorf("passkey store %s has version %d", s.path(), record.Version)
	}
	return &record, nil
}

func (s *Store) read() (Record, error) {
	record, err := s.readRaw()
	if err != nil {
		return Record{}, err
	}
	if record == nil || record.RPID != s.rpID {
		return s.empty(), nil
	}
	return *record, nil
}

func (s *Store) update(change func(*Record) error) (Record, error) {
	lock, err := os.OpenFile(filepath.Join(s.dir, storeLockName), os.O_RDWR|os.O_CREATE|syscall.O_NOFOLLOW, 0o600)
	if err != nil {
		return Record{}, err
	}
	defer lock.Close()
	if err := syscall.Flock(int(lock.Fd()), syscall.LOCK_EX); err != nil {
		return Record{}, err
	}
	defer syscall.Flock(int(lock.Fd()), syscall.LOCK_UN)
	record, err := s.read()
	if err != nil {
		return Record{}, err
	}
	if len(record.UserHandle) == 0 {
		record.UserHandle = make([]byte, userHandleBytes)
		rand.Read(record.UserHandle)
	}
	if err := change(&record); err != nil {
		return Record{}, err
	}
	encoded, err := json.MarshalIndent(record, "", "  ")
	if err != nil {
		return Record{}, err
	}
	temporary, err := os.CreateTemp(s.dir, ".passkeys-*")
	if err != nil {
		return Record{}, err
	}
	defer os.Remove(temporary.Name())
	if err := temporary.Chmod(0o600); err != nil {
		temporary.Close()
		return Record{}, err
	}
	if _, err := temporary.Write(append(encoded, '\n')); err != nil {
		temporary.Close()
		return Record{}, err
	}
	if err := temporary.Sync(); err != nil {
		temporary.Close()
		return Record{}, err
	}
	if err := temporary.Close(); err != nil {
		return Record{}, err
	}
	if err := os.Rename(temporary.Name(), s.path()); err != nil {
		return Record{}, err
	}
	return record, nil
}

func (s *Store) Handle() ([]byte, error) {
	record, err := s.Load()
	if err != nil {
		return nil, err
	}
	if len(record.UserHandle) > 0 {
		return record.UserHandle, nil
	}
	record, err = s.update(func(*Record) error { return nil })
	return record.UserHandle, err
}

func (s *Store) Add(entry Entry) error {
	_, err := s.update(func(record *Record) error {
		if _, ok := record.find(entry.ID); ok {
			return errors.New("this passkey is already registered")
		}
		record.Credentials = append(record.Credentials, entry)
		return nil
	})
	return err
}

func (s *Store) Remove(id []byte) error {
	_, err := s.update(func(record *Record) error {
		for i, entry := range record.Credentials {
			if bytes.Equal(entry.ID, id) {
				record.Credentials = append(record.Credentials[:i:i], record.Credentials[i+1:]...)
				return nil
			}
		}
		return ErrUnknownCredential
	})
	return err
}

func (s *Store) used(credential *webauthn.Credential) error {
	_, err := s.update(func(record *Record) error {
		for i := range record.Credentials {
			if bytes.Equal(record.Credentials[i].ID, credential.ID) {
				record.Credentials[i].SignCount = credential.Authenticator.SignCount
				record.Credentials[i].BackupState = credential.Flags.BackupState
				return nil
			}
		}
		return ErrUnknownCredential
	})
	return err
}

func StoredRPID(dir string) (string, error) {
	record, err := (&Store{dir: dir}).readRaw()
	if err != nil || record == nil {
		return "", err
	}
	return record.RPID, nil
}
