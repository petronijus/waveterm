// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package remote

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"errors"
	"net"
	"os"
	"path/filepath"
	"testing"

	"github.com/wavetermdev/waveterm/pkg/genconn"
	"github.com/wavetermdev/waveterm/pkg/userinput"
	"github.com/wavetermdev/waveterm/pkg/wconfig"
	"golang.org/x/crypto/ssh"
)

type fakeInputProvider struct {
	requests []*userinput.UserInputRequest
	answer   func(ctx context.Context) (*userinput.UserInputResponse, error)
}

func (p *fakeInputProvider) GetUserInput(ctx context.Context, request *userinput.UserInputRequest) (*userinput.UserInputResponse, error) {
	p.requests = append(p.requests, request)
	return p.answer(ctx)
}

func askAboutHostKey(t *testing.T, ctx context.Context, provider *fakeInputProvider, knownHostsFile string) error {
	t.Helper()
	userinput.SetUserInputProvider(provider)
	t.Cleanup(func() { userinput.SetUserInputProvider(&userinput.FrontendProvider{}) })
	pubKey, _, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	hostKey, err := ssh.NewPublicKey(pubKey)
	if err != nil {
		t.Fatal(err)
	}
	keywords := &wconfig.ConnKeywords{SshUserKnownHostsFile: []string{knownHostsFile}}
	if os.Geteuid() == 0 {
		// root, as in a container, goes only by the files of the system
		keywords = &wconfig.ConnKeywords{SshGlobalKnownHostsFile: []string{knownHostsFile}}
	}
	callback, _, err := createHostKeyCallback(ctx, keywords)
	if err != nil {
		t.Fatal(err)
	}
	return callback("203.0.113.5:22", &net.TCPAddr{IP: net.ParseIP("203.0.113.5"), Port: 22}, hostKey)
}

func TestHostKeyQuestionNamesTheConnection(t *testing.T) {
	for _, fileExists := range []bool{false, true} {
		knownHostsFile := filepath.Join(t.TempDir(), "ssh", "known_hosts")
		if fileExists {
			if err := writeToKnownHosts(knownHostsFile, "", nil); err != nil {
				t.Fatal(err)
			}
		}
		provider := &fakeInputProvider{answer: func(context.Context) (*userinput.UserInputResponse, error) {
			return &userinput.UserInputResponse{Confirm: true}, nil
		}}
		ctx := genconn.ContextWithConnDataAndName(context.Background(), "", "me@myserver")
		if err := askAboutHostKey(t, ctx, provider, knownHostsFile); err != nil {
			t.Fatalf("file exists %v: %v", fileExists, err)
		}
		if len(provider.requests) != 1 || provider.requests[0].ConnName != "me@myserver" {
			t.Fatalf("file exists %v: expected one question for me@myserver, got %+v", fileExists, provider.requests)
		}
		if content, err := os.ReadFile(knownHostsFile); err != nil || len(content) < 10 {
			t.Fatalf("file exists %v: the key was not stored: %q %v", fileExists, content, err)
		}
	}
}

func TestHostKeyQuestionEndsWithTheConnect(t *testing.T) {
	ctx, cancelFn := context.WithCancel(genconn.ContextWithConnDataAndName(context.Background(), "", "me@myserver"))
	defer cancelFn()
	provider := &fakeInputProvider{answer: func(askCtx context.Context) (*userinput.UserInputResponse, error) {
		cancelFn()
		if askCtx.Err() == nil {
			return nil, errors.New("the question outlives the connect")
		}
		return nil, askCtx.Err()
	}}
	err := askAboutHostKey(t, ctx, provider, filepath.Join(t.TempDir(), "known_hosts"))
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("expected the canceled connect, got %v", err)
	}
}
