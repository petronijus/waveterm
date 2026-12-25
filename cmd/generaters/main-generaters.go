// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

// Writes the Rust side of the RPC from the Go types, to standard output.
// `just gen` puts it into crates/wave-backend.
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"reflect"
	"sort"
	"strings"
	"time"
	"unicode"

	"github.com/wavetermdev/waveterm/pkg/blockcontroller"
	"github.com/wavetermdev/waveterm/pkg/filestore"
	"github.com/wavetermdev/waveterm/pkg/userinput"
	"github.com/wavetermdev/waveterm/pkg/waveobj"
	"github.com/wavetermdev/waveterm/pkg/wconfig"
	"github.com/wavetermdev/waveterm/pkg/wps"
	"github.com/wavetermdev/waveterm/pkg/wshrpc"
	"github.com/wavetermdev/waveterm/pkg/wshutil"
)

// Types that no command names: what events carry and what the store holds.
var extraTypes = []any{
	blockcontroller.BlockControllerRuntimeStatus{},
	filestore.WaveFile{},
	userinput.UserInputRequest{},
	waveobj.Block{},
	waveobj.Client{},
	waveobj.LayoutActionData{},
	waveobj.LayoutState{},
	waveobj.Tab{},
	waveobj.WaveObjUpdate{},
	waveobj.Window{},
	waveobj.Workspace{},
	wconfig.WatcherUpdate{},
	wps.WSFileEventData{},
	wshrpc.BlockJobStatusData{},
	wshutil.RpcMessage{},
}

// Types with their own JSON form.
var fixedTypes = map[reflect.Type]string{
	reflect.TypeOf(waveobj.ORef{}):                 "ORef",
	reflect.TypeOf(waveobj.MetaMapType{}):          "Meta",
	reflect.TypeOf(wshrpc.MetaSettingsType{}):      "Meta",
	reflect.TypeOf(json.RawMessage{}):              "Value",
	reflect.TypeOf(time.Duration(0)):               "i64",
	reflect.TypeOf(time.Time{}):                    "String",
	reflect.TypeOf([]byte{}):                       "String",
	reflect.TypeOf((*any)(nil)).Elem():             "Value",
	reflect.TypeOf((*waveobj.WaveObj)(nil)).Elem(): "Value",
}

// Types whose MarshalJSON writes just what the field tags say.
var plainMarshalers = map[reflect.Type]bool{
	reflect.TypeOf(waveobj.WaveObjUpdate{}): true,
}

var marshalerType = reflect.TypeOf((*json.Marshaler)(nil)).Elem()

var keywords = map[string]bool{
	"as": true, "async": true, "await": true, "box": true, "break": true, "const": true, "continue": true,
	"crate": true, "do": true, "dyn": true, "else": true, "enum": true, "extern": true, "final": true, "fn": true,
	"for": true, "gen": true, "if": true, "impl": true, "in": true, "let": true, "loop": true, "macro": true,
	"match": true, "mod": true, "move": true, "mut": true, "override": true, "priv": true, "pub": true, "ref": true,
	"return": true, "static": true, "struct": true, "trait": true, "true": true, "try": true, "type": true,
	"typeof": true, "unsafe": true, "unsized": true, "use": true, "virtual": true, "where": true, "while": true,
	"yield": true, "abstract": true, "become": true, "false": true,
}

type generator struct {
	names   map[string]reflect.Type
	structs map[string]string
}

func snake(name string) string {
	runes := []rune(name)
	var out strings.Builder
	for i, r := range runes {
		if r == '_' || r == ':' || r == '-' || r == '*' || r == '@' || r == '.' {
			out.WriteRune('_')
			continue
		}
		if unicode.IsUpper(r) && i > 0 && runes[i-1] != '_' {
			afterLower := !unicode.IsUpper(runes[i-1])
			beforeLower := i+1 < len(runes) && unicode.IsLower(runes[i+1])
			if afterLower || beforeLower {
				out.WriteRune('_')
			}
		}
		out.WriteRune(unicode.ToLower(r))
	}
	// Go writes the plural of an initialism as "OIDs".
	return strings.NewReplacer("i_ds", "ids", "o_ref", "oref").Replace(out.String())
}

func identifier(name string) string {
	if keywords[name] {
		return "r#" + name
	}
	return name
}

func (g *generator) rust(t reflect.Type) string {
	if fixed, ok := fixedTypes[t]; ok {
		return fixed
	}
	if t.Kind() != reflect.Interface && !plainMarshalers[t] && t.Kind() != reflect.Pointer &&
		(t.Implements(marshalerType) || reflect.PointerTo(t).Implements(marshalerType)) {
		panic(fmt.Sprintf("%s writes its own JSON: say what it is in fixedTypes", t))
	}
	switch t.Kind() {
	case reflect.Bool:
		return "bool"
	case reflect.String:
		return "String"
	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64:
		return "i64"
	case reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64:
		return "u64"
	case reflect.Float32, reflect.Float64:
		return "f64"
	case reflect.Interface:
		return "Value"
	case reflect.Slice, reflect.Array:
		return "Vec<" + g.rust(t.Elem()) + ">"
	case reflect.Map:
		value := g.rust(t.Elem())
		if value == "Value" {
			return "Meta"
		}
		return "BTreeMap<String, " + value + ">"
	case reflect.Pointer:
		inner := g.rust(t.Elem())
		if t.Elem().Kind() == reflect.Struct && contains(t.Elem(), t.Elem(), map[reflect.Type]bool{}) {
			return "Option<Box<" + inner + ">>"
		}
		return "Option<" + inner + ">"
	case reflect.Struct:
		return g.structure(t)
	}
	panic(fmt.Sprintf("no Rust type for %s", t))
}

// Whether a value of type `in` holds a `what` without a Vec or a map between.
func contains(in, what reflect.Type, seen map[reflect.Type]bool) bool {
	if in.Kind() != reflect.Struct || seen[in] {
		return false
	}
	seen[in] = true
	for i := range in.NumField() {
		field := in.Field(i).Type
		if field.Kind() == reflect.Pointer {
			field = field.Elem()
		}
		if field == what || contains(field, what, seen) {
			return true
		}
	}
	return false
}

func (g *generator) structure(t reflect.Type) string {
	name := t.Name()
	if name == "" {
		panic("an anonymous struct")
	}
	if known, ok := g.names[name]; ok {
		if known != t {
			panic(fmt.Sprintf("two types are called %s: %s and %s", name, known.PkgPath(), t.PkgPath()))
		}
		return name
	}
	g.names[name] = t
	var out strings.Builder
	out.WriteString("#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]\n#[serde(default)]\n")
	fmt.Fprintf(&out, "pub struct %s {\n", name)
	g.fields(t, &out, map[string]bool{})
	out.WriteString("}\n")
	g.structs[name] = out.String()
	return name
}

func (g *generator) fields(t reflect.Type, out *strings.Builder, used map[string]bool) {
	for i := range t.NumField() {
		field := t.Field(i)
		tag, options, _ := strings.Cut(field.Tag.Get("json"), ",")
		if tag == "-" || (!field.IsExported() && !field.Anonymous) {
			continue
		}
		if field.Anonymous && tag == "" {
			inner := field.Type
			if inner.Kind() == reflect.Pointer {
				inner = inner.Elem()
			}
			if inner.Kind() == reflect.Struct {
				g.fields(inner, out, used)
				continue
			}
		}
		if field.Type.Kind() == reflect.Func || field.Type.Kind() == reflect.Chan {
			panic(fmt.Sprintf("%s.%s cannot be JSON", t, field.Name))
		}
		if tag == "" {
			tag = field.Name
		}
		// "ai:*" and "ai:model" are keys of the settings; the Go name of a
		// field says less than its key there.
		name := snake(field.Name)
		if strings.Contains(tag, ":") {
			name = strings.Trim(snake(strings.ReplaceAll(tag, ":*", "_all")), "_")
		}
		if used[name] {
			panic(fmt.Sprintf("%s has two fields %s", t, name))
		}
		used[name] = true

		kind := g.rust(field.Type)
		var serde []string
		if name != tag {
			serde = append(serde, fmt.Sprintf("rename = %q", tag))
		}
		if strings.HasPrefix(kind, "Option<") {
			if strings.Contains(options, "omitempty") {
				serde = append(serde, `skip_serializing_if = "Option::is_none"`)
			}
		} else {
			// Go writes a nil slice or map as null.
			if strings.HasPrefix(kind, "Vec<") || strings.HasPrefix(kind, "BTreeMap<") || kind == "Meta" {
				serde = append(serde, `deserialize_with = "null_as_default"`)
			}
			if strings.Contains(options, "omitempty") {
				serde = append(serde, `skip_serializing_if = "is_default"`)
			}
		}
		if len(serde) > 0 {
			fmt.Fprintf(out, "    #[serde(%s)]\n", strings.Join(serde, ", "))
		}
		fmt.Fprintf(out, "    pub %s: %s,\n", identifier(name), kind)
	}
}

func argument(kind string) string {
	switch kind {
	case "String":
		return "&str"
	case "bool", "i64", "u64", "f64":
		return kind
	}
	if inner, ok := strings.CutPrefix(kind, "Vec<"); ok {
		return "&[" + strings.TrimSuffix(inner, ">") + "]"
	}
	return "&" + kind
}

func (g *generator) method(decl *wshrpc.WshRpcMethodDecl) string {
	name := identifier(snake(strings.TrimSuffix(decl.MethodName, "Command")))
	var parameters, values []string
	for i, t := range decl.CommandDataTypes {
		parameter := "data"
		if len(decl.CommandDataTypes) > 1 {
			parameter = fmt.Sprintf("data%d", i+1)
		}
		parameters = append(parameters, parameter+": "+argument(g.rust(t)))
		values = append(values, parameter)
	}
	data := "&()"
	if len(values) == 1 {
		data = "&" + values[0]
		if strings.Contains(parameters[0], ": &") {
			data = values[0]
		}
	} else if len(values) > 1 {
		data = `&serde_json::json!({ "args": [` + strings.Join(values, ", ") + "] })"
	}
	response := "()"
	if decl.DefaultResponseDataType != nil {
		response = g.rust(decl.DefaultResponseDataType)
	}
	call, result := "call", "Result<"+response+", RpcError>"
	if decl.CommandType == wshrpc.RpcType_ResponseStream {
		call, result = "stream", "Result<Stream<"+response+">, RpcError>"
	}
	return fmt.Sprintf("    pub fn %s(&self%s) -> %s {\n        self.%s(%q, %s)\n    }\n",
		name, strings.Join(append([]string{""}, parameters...), ", "), result, call, decl.Command, data)
}

func sorted[V any](m map[string]V) []string {
	keys := make([]string, 0, len(m))
	for key := range m {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}

func main() {
	g := &generator{names: map[string]reflect.Type{}, structs: map[string]string{}}
	for _, extra := range extraTypes {
		g.rust(reflect.TypeOf(extra))
	}
	commands := wshrpc.GenerateWshCommandDeclMap()
	var methods []string
	for _, command := range sorted(commands) {
		methods = append(methods, g.method(commands[command]))
	}

	var out strings.Builder
	out.WriteString("// Generated by `just gen` from Wave's Go types. Do not edit.\n\n")
	out.WriteString("use std::collections::BTreeMap;\n\nuse serde::{Deserialize, Serialize};\nuse serde_json::Value;\n\n")
	out.WriteString("use crate::client::{Caller, RpcError, Stream};\n")
	out.WriteString("use crate::json::{Meta, ORef, is_default, null_as_default};\n\n")
	out.WriteString("/// The names of the events a client can subscribe to.\npub mod event {\n")
	for _, event := range wps.AllEvents {
		fmt.Fprintf(&out, "    pub const %s: &str = %q;\n", strings.ToUpper(snake(event)), event)
	}
	out.WriteString("}\n\n")
	for _, name := range sorted(g.structs) {
		out.WriteString(g.structs[name] + "\n")
	}
	out.WriteString("impl Caller<'_> {\n" + strings.Join(methods, "\n") + "}\n")
	if _, err := os.Stdout.WriteString(out.String()); err != nil {
		panic(err)
	}
}
