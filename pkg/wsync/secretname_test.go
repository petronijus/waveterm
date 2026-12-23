// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package wsync

import (
	"regexp"
	"testing"

	"github.com/wavetermdev/waveterm/pkg/secretstore"
)

func TestWebDAVPasswordCanBeStored(t *testing.T) {
	if !regexp.MustCompile(secretstore.SecretNamePattern).MatchString(SecretName_WebDAVPassword) {
		t.Fatalf("the secret store refuses the name %q", SecretName_WebDAVPassword)
	}
}
