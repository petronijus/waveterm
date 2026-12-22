// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package web

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/wavetermdev/waveterm/pkg/filestore"
	"github.com/wavetermdev/waveterm/pkg/wavebase"
	"github.com/wavetermdev/waveterm/pkg/wshrpc"
)

func patternByte(offset int64) byte {
	return byte(offset % 251)
}

func appendPattern(t *testing.T, zoneId string, name string, offset int64, size int) int64 {
	data := make([]byte, size)
	for i := range data {
		data[i] = patternByte(offset + int64(i))
	}
	if err := filestore.WFS.AppendData(context.Background(), zoneId, name, data); err != nil {
		t.Errorf("error appending: %v", err)
	}
	return offset + int64(size)
}

func fetchWaveFile(url string) ([]byte, int64, error) {
	resp, err := http.Get(url)
	if err != nil {
		return nil, 0, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return nil, 0, fmt.Errorf("status %d", resp.StatusCode)
	}
	body, err := io.ReadAll(resp.Body)
	if err != nil {
		return nil, 0, fmt.Errorf("incomplete body (%d bytes): %w", len(body), err)
	}
	infoJson, err := base64.StdEncoding.DecodeString(resp.Header.Get(WaveZoneFileInfoHeaderKey))
	if err != nil {
		return nil, 0, err
	}
	var info filestore.WaveFile
	if err := json.Unmarshal(infoJson, &info); err != nil {
		return nil, 0, err
	}
	return body, info.Size, nil
}

// The terminal places a response by its end offset (file info size), so while the file is being
// written the body must arrive complete and end exactly there.
func TestHandleWaveFileWhileAppending(t *testing.T) {
	prevDataHome := wavebase.DataHome_VarCache
	wavebase.DataHome_VarCache = t.TempDir()
	t.Cleanup(func() { wavebase.DataHome_VarCache = prevDataHome })
	if err := os.MkdirAll(filepath.Join(wavebase.DataHome_VarCache, wavebase.WaveDBDir), 0700); err != nil {
		t.Fatal(err)
	}
	if err := filestore.InitFilestore(); err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(http.HandlerFunc(handleWaveFile))
	defer server.Close()

	for _, circular := range []bool{true, false} {
		t.Run(fmt.Sprintf("circular=%v", circular), func(t *testing.T) {
			zoneId, name := uuid.NewString(), "term"
			opts := wshrpc.FileOpts{}
			if circular {
				opts = wshrpc.FileOpts{Circular: true, MaxSize: 4 * filestore.DefaultPartDataSize}
			}
			if err := filestore.WFS.MakeFile(context.Background(), zoneId, name, nil, opts); err != nil {
				t.Fatal(err)
			}
			url := fmt.Sprintf("%s/wave/file?zoneid=%s&name=%s", server.URL, zoneId, name)
			size := appendPattern(t, zoneId, name, 0, 5*filestore.DefaultPartDataSize)

			stop, done := make(chan struct{}), make(chan struct{})
			go func() {
				defer close(done)
				offset := size
				for {
					select {
					case <-stop:
						return
					default:
						offset = appendPattern(t, zoneId, name, offset, 997)
						time.Sleep(100 * time.Microsecond)
					}
				}
			}()
			for i := 0; i < 60; i++ {
				body, end, err := fetchWaveFile(url)
				if err != nil {
					t.Errorf("request %d: %v", i, err)
					break
				}
				start := end - int64(len(body))
				for j, b := range body {
					if b != patternByte(start+int64(j)) {
						t.Fatalf("request %d: wrong byte at offset %d (body %d..%d)", i, start+int64(j), start, end)
					}
				}
			}
			close(stop)
			<-done

			_, end, err := fetchWaveFile(url)
			if err != nil {
				t.Fatal(err)
			}
			for _, offset := range []int64{end - 10, end, end + 1000} {
				body, _, err := fetchWaveFile(fmt.Sprintf("%s&offset=%d", url, offset))
				if err != nil {
					t.Fatalf("offset %d of %d: %v", offset, end, err)
				}
				if expected := max(end-offset, 0); int64(len(body)) != expected {
					t.Errorf("offset %d of %d: got %d bytes, expected %d", offset, end, len(body), expected)
				}
			}
		})
	}
}
