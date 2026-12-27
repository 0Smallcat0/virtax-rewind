package main

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/google/go-containerregistry/pkg/name"
)

// asked is what a server of the test's own was asked: each request's path
// and the Authorization it carried.
type asked struct {
	sync.Mutex
	lines []string
}

func (a *asked) saw(r *http.Request) {
	a.Lock()
	defer a.Unlock()
	a.lines = append(a.lines, r.URL.Path+" "+r.Header.Get("Authorization"))
}

func (a *asked) credentialed() bool {
	a.Lock()
	defer a.Unlock()
	for _, line := range a.lines {
		if strings.Contains(line, "Basic ") || strings.Contains(line, "Bearer ") {
			return true
		}
	}
	return false
}

func fetchedWith(t *testing.T, registry *httptest.Server) {
	t.Helper()
	reference, err := name.ParseReference(strings.TrimPrefix(registry.URL, "http://")+"/app:1", name.Insecure)
	if err != nil {
		t.Fatal(err)
	}
	for _, reachText := range []string{`{"anywhere":true}`, fmt.Sprintf(`{"registries":[%q],"public":["127.0.0.1"]}`, strings.TrimPrefix(registry.URL, "http://"))} {
		r, err := reachOf(reachText)
		if err != nil {
			t.Fatal(err)
		}
		_, err = fetch(context.Background(), reference, "the-user", "the-password", r, "amd64", false)
		if err == nil {
			t.Fatalf("under %s the fetch was done", reachText)
		}
		var kept *withheld
		if !errors.As(err, &kept) {
			t.Errorf("under %s it failed otherwise: %v", reachText, err)
		}
	}
}

func TestACredentialIsNeverSentToATokenEndpointOnAnotherHostOverHTTP(t *testing.T) {
	var other asked
	elsewhere := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		other.saw(r)
		w.WriteHeader(http.StatusUnauthorized)
	}))
	defer elsewhere.Close()
	registry := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("WWW-Authenticate", fmt.Sprintf(`Bearer realm="%s/token",service="registry"`, elsewhere.URL))
		w.WriteHeader(http.StatusUnauthorized)
	}))
	defer registry.Close()
	fetchedWith(t, registry)
	if other.credentialed() {
		t.Errorf("the other host was given the credential: %v", other.lines)
	}
}

func TestAChallengeFromAHostARedirectLedToIsAnsweredWithNoCredential(t *testing.T) {
	var other asked
	var elsewhere *httptest.Server
	elsewhere = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		other.saw(r)
		w.Header().Set("WWW-Authenticate", fmt.Sprintf(`Bearer realm="%s/token",service="registry"`, elsewhere.URL))
		w.WriteHeader(http.StatusUnauthorized)
	}))
	defer elsewhere.Close()
	registry := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, elsewhere.URL+r.URL.Path, http.StatusFound)
	}))
	defer registry.Close()
	fetchedWith(t, registry)
	if other.credentialed() {
		t.Errorf("the host the redirect led to was given the credential: %v", other.lines)
	}
}

// The registry's own token endpoint, on its own host over the http it is
// asked over at the address given, is given the credential, and its token
// goes to the registry.
func TestTheRegistrysOwnTokenEndpointIsGivenTheCredential(t *testing.T) {
	var own asked
	var registry *httptest.Server
	registry = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		own.saw(r)
		switch {
		case r.URL.Path == "/token":
			_, _ = w.Write([]byte(`{"token":"the-token"}`))
		case r.Header.Get("Authorization") == "Bearer the-token":
			w.WriteHeader(http.StatusNotFound)
		default:
			w.Header().Set("WWW-Authenticate", fmt.Sprintf(`Bearer realm="%s/token",service="registry"`, registry.URL))
			w.WriteHeader(http.StatusUnauthorized)
		}
	}))
	defer registry.Close()
	reference, _ := name.ParseReference(strings.TrimPrefix(registry.URL, "http://")+"/app:1", name.Insecure)
	r, _ := reachOf(`{"anywhere":true}`)
	_, err := fetch(context.Background(), reference, "the-user", "the-password", r, "amd64", false)
	var kept *withheld
	if errors.As(err, &kept) {
		t.Fatalf("its own endpoint was refused: %v", err)
	}
	joined := strings.Join(own.lines, "\n")
	if !strings.Contains(joined, "/token Basic dGhlLXVzZXI6dGhlLXBhc3N3b3Jk") || !strings.Contains(joined, "Bearer the-token") {
		t.Errorf("the token endpoint had the credential and the registry the token: %s", joined)
	}
}

func TestATokenEndpointIsHeldToTheRegistrysDomainOnlyWhenThatIsOn(t *testing.T) {
	for _, each := range []struct {
		registry, realm string
		elsewhere       bool
	}{
		{"index.docker.io", "auth.docker.io", false},
		{"registry.gitlab.com", "gitlab.com", false},
		{"ghcr.io", "ghcr.io", false},
		{"registry.example.co.uk", "auth.example.co.uk", false},
		{"registry.example.com", "auth.other.com", true},
		{"10.0.0.5:5000", "10.0.0.5:5001", false},
		{"10.0.0.5:5000", "10.0.0.6", true},
	} {
		if got := realmElsewhere(each.registry, each.realm); got != each.elsewhere {
			t.Errorf("realmElsewhere(%q, %q) is %v", each.registry, each.realm, got)
		}
	}
	if heldToTheRegistrysDomain {
		t.Error("held to the registry's domain is off until its owner turns it on")
	}
}
