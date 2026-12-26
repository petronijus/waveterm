package wconfig

import "testing"

// Who comes from 0.14 has a settings.json without this key.
func TestTelemetryIsOffUnlessAsked(t *testing.T) {
	defaults, errs := ReadDefaultsConfigFile("settings.json")
	if len(errs) > 0 {
		t.Fatalf("the defaults cannot be read: %v", errs)
	}
	if enabled, ok := defaults[ConfigKey_TelemetryEnabled].(bool); !ok || enabled {
		t.Fatalf("telemetry:enabled is %v by default, the app says that usage data is off", defaults[ConfigKey_TelemetryEnabled])
	}
}
