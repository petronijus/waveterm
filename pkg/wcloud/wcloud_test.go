package wcloud

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/wavetermdev/waveterm/pkg/wavebase"
)

func TestDiagnosticPingNeedsTelemetry(t *testing.T) {
	pings := 0
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { pings++ }))
	defer server.Close()
	wavebase.Dev_VarCache, WCloudPingEndpoint_VarCache = "1", server.URL
	defer func() { wavebase.Dev_VarCache, WCloudPingEndpoint_VarCache = "", "" }()

	for _, enabled := range []bool{false, true} {
		before := pings
		if err := SendDiagnosticPing(context.Background(), "client", enabled); err != nil {
			t.Fatalf("telemetry %v: %v", enabled, err)
		}
		if sent := pings > before; sent != enabled {
			t.Errorf("telemetry %v: sent %v", enabled, sent)
		}
	}
}
