package main

import (
	"io"
	"net/http"
	neturl "net/url"
	"regexp"
	"strings"
	"sync"

	"github.com/google/go-containerregistry/pkg/name"
)

// withheld is a fetch's credential kept from a host it is not for: nothing
// was sent there.
type withheld struct{ why string }

func (w *withheld) Error() string { return w.why }

var (
	errNotTheRegistrys    = &withheld{"the registry's credential is kept from a host that is neither the registry nor a token endpoint the registry's own answer named: nothing is sent"}
	errOverHTTP           = &withheld{"the registry's credential is kept from a token endpoint reached over http, which only the registry itself, at the address it was given, may be: nothing is sent"}
	errChallengeElsewhere = &withheld{"a challenge came from another host than the registry, where a redirect led: the registry's credential is not sent"}
)

// keeping is the transport of a fetch that holds a credential: the
// credential goes to the registry alone, and to the token endpoints the
// registry's own challenges name, over https (over http only where the
// registry itself is, at the address it was given). A challenge from
// another host, where a redirect led, fails the fetch, and nothing is sent
// in answer to it. Whatever go-containerregistry does with the credential,
// every request it makes passes here.
type keeping struct {
	inner    http.RoundTripper
	registry string
	// insecure: the registry itself is asked over http.
	insecure bool
	mu       sync.Mutex
	// realms are the token endpoints the registry's own challenges named,
	// as scheme://host.
	realms map[string]bool
}

// keptFor is `inner` for a fetch of `reference`: as it is when the fetch
// holds no credential, else keeping the credential to where it is for.
func keptFor(inner http.RoundTripper, reference name.Reference, credentialed bool) http.RoundTripper {
	if !credentialed {
		return inner
	}
	registry := reference.Context().Registry
	return &keeping{
		inner:    inner,
		registry: hostOf(registry.Scheme(), registry.RegistryStr()),
		insecure: registry.Scheme() == "http",
		realms:   map[string]bool{},
	}
}

// hostOf is `host` as it is compared: lower case, without the scheme's own
// port.
func hostOf(scheme, host string) string {
	host = strings.ToLower(host)
	switch {
	case scheme == "https" && strings.HasSuffix(host, ":443"):
		return strings.TrimSuffix(host, ":443")
	case scheme == "http" && strings.HasSuffix(host, ":80"):
		return strings.TrimSuffix(host, ":80")
	}
	return host
}

func (k *keeping) RoundTrip(request *http.Request) (*http.Response, error) {
	host := hostOf(request.URL.Scheme, request.URL.Host)
	own := host == k.registry
	k.mu.Lock()
	realm := k.realms[request.URL.Scheme+"://"+host]
	k.mu.Unlock()
	// A credential rides in the Authorization header, or in the body of a
	// token exchange's POST.
	carries := request.Header.Get("Authorization") != "" || request.Method == http.MethodPost
	if carries {
		if !own && !realm {
			return nil, errNotTheRegistrys
		}
		if request.URL.Scheme != "https" && !(own && k.insecure) {
			return nil, errOverHTTP
		}
	}
	response, err := k.inner.RoundTrip(request)
	if err != nil {
		return nil, err
	}
	challenges := response.Header.Values("WWW-Authenticate")
	if response.StatusCode != http.StatusUnauthorized || len(challenges) == 0 {
		return response, nil
	}
	if own {
		k.learn(challenges)
		return response, nil
	}
	if realm {
		return response, nil
	}
	_, _ = io.Copy(io.Discard, io.LimitReader(response.Body, 1<<16))
	_ = response.Body.Close()
	return nil, errChallengeElsewhere
}

// realmParameter is the realm a Bearer challenge names.
var realmParameter = regexp.MustCompile(`(?i)\brealm\s*=\s*"([^"]*)"`)

// learn keeps the token endpoints the registry's own Bearer challenges
// name. A Basic challenge's realm is a name, not an endpoint.
func (k *keeping) learn(challenges []string) {
	k.mu.Lock()
	defer k.mu.Unlock()
	for _, challenge := range challenges {
		if !strings.HasPrefix(strings.ToLower(strings.TrimSpace(challenge)), "bearer") {
			continue
		}
		found := realmParameter.FindStringSubmatch(challenge)
		if found == nil {
			continue
		}
		endpoint, err := neturl.Parse(found[1])
		if err != nil || endpoint.Host == "" {
			continue
		}
		host := hostOf(endpoint.Scheme, endpoint.Host)
		if heldToTheRegistrysDomain && realmElsewhere(k.registry, host) {
			continue
		}
		k.realms[strings.ToLower(endpoint.Scheme)+"://"+host] = true
	}
}

// heldToTheRegistrysDomain is whether a token endpoint must lie in the
// registry's own registrable domain ([realmElsewhere]): off, as a registry
// whose token service is on another domain would then fail.
const heldToTheRegistrysDomain = false

// realmElsewhere is whether `realm` lies outside the registrable domain of
// `registry`, both hosts as hostOf gives them: the domain is taken as the
// last two labels, three under a two-level public suffix this knows, and
// an address is its own domain.
func realmElsewhere(registry, realm string) bool {
	return registrable(registry) != registrable(realm)
}

// twoLevel are the public suffixes of two labels a registry is known under.
var twoLevel = map[string]bool{
	"co.uk": true, "com.au": true, "com.cn": true, "co.jp": true, "com.br": true, "co.in": true,
}

func registrable(host string) string {
	if at := strings.LastIndexByte(host, ':'); at >= 0 && !strings.Contains(host[at:], "]") {
		host = host[:at]
	}
	host = strings.Trim(host, "[]")
	labels := strings.Split(host, ".")
	if len(labels) <= 2 || isAddress(host) {
		return host
	}
	keep := 2
	if twoLevel[strings.Join(labels[len(labels)-2:], ".")] {
		keep = 3
	}
	if keep > len(labels) {
		keep = len(labels)
	}
	return strings.Join(labels[len(labels)-keep:], ".")
}

func isAddress(host string) bool {
	return strings.Contains(host, ":") || strings.Trim(host, "0123456789.") == ""
}
