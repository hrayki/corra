package main

import (
	"encoding/json"
	"os"
	"reflect"
	"testing"
)

type contractCase struct {
	Name     string          `json:"name"`
	Request  json.RawMessage `json:"request"`
	Response json.RawMessage `json:"response"`
}

func sameJSON(t *testing.T, what string, want json.RawMessage, got any) {
	t.Helper()
	encoded, err := json.Marshal(got)
	if err != nil {
		t.Fatal(err)
	}
	var a, b any
	if err := json.Unmarshal(want, &a); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(encoded, &b); err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(a, b) {
		t.Fatalf("the helper's %s types give\n  %s\nbut testdata/contract.json has\n  %s", what, encoded, want)
	}
}

func TestTheHelperSpeaksTheHubsContract(t *testing.T) {
	data, err := os.ReadFile("testdata/contract.json")
	if err != nil {
		t.Fatal(err)
	}
	var cases []contractCase
	if err := decodeStrict(data, &cases); err != nil {
		t.Fatal(err)
	}
	covered := map[string]bool{}
	for _, c := range cases {
		t.Run(c.Name, func(t *testing.T) {
			if c.Request == nil {
				var reply errorReply
				if err := decodeStrict(c.Response, &reply); err != nil {
					t.Fatalf("the helper's error reply can't hold %s: %v", c.Response, err)
				}
				sameJSON(t, "error reply", c.Response, reply)
				return
			}
			var h header
			if err := json.Unmarshal(c.Request, &h); err != nil {
				t.Fatal(err)
			}
			covered[h.Op] = true
			o, req, err := parse(c.Request)
			if err != nil {
				t.Fatalf("the helper can't read %s: %v", c.Request, err)
			}
			sameJSON(t, "request", c.Request, req)
			reply := o.reply()
			if err := decodeStrict(c.Response, reply); err != nil {
				t.Fatalf("the helper's reply can't hold %s: %v", c.Response, err)
			}
			sameJSON(t, "reply", c.Response, reply)
		})
	}
	for name := range ops {
		if !covered[name] {
			t.Errorf("testdata/contract.json has no case for the %q op", name)
		}
	}
}
