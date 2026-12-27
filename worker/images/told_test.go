package main

import (
	"fmt"
	"io"
	"net/http"
	"strings"
	"testing"

	"github.com/google/go-containerregistry/pkg/v1/remote/transport"
)

func TestAReasonNeverHoldsAURLsUserQueryOrFragmentNorATokenServersAnswer(t *testing.T) {
	for _, reason := range []string{
		`layer 0 is not the tar it claims to be: Get "https://storage.example/blob/sha256:ab?X-Amz-Signature=sig-of-the-store&X-Amz-Credential=cred": dial tcp: i/o timeout`,
		`GET https://someone:pass-of-the-user@registry.example/v2/app/manifests/1#frag-secret: unexpected status code 500`,
		"no token in bearer response:\n{\"refresh_token\":\"refresh-of-the-server\"}",
	} {
		said := withoutSecrets(reason)
		for _, secret := range []string{"sig-of-the-store", "cred", "pass-of-the-user", "frag-secret", "refresh-of-the-server"} {
			if strings.Contains(said, secret) {
				t.Errorf("%q holds %q", said, secret)
			}
		}
	}
	if said := withoutSecrets(`Get "https://storage.example/blob/x?sig=1": refused`); !strings.Contains(said, "https://storage.example/blob/x") {
		t.Errorf("the URL is still named by its host and path: %q", said)
	}
	if said := withoutSecrets("layer 0 unpacks to sha256:ab"); said != "layer 0 unpacks to sha256:ab" {
		t.Errorf("a reason without a URL is as it was: %q", said)
	}
}

func TestAURLIsSaidWithoutItsSecretsHoweverItIsWrittenOrQuoted(t *testing.T) {
	for _, reason := range []string{
		`Get "https://h.example/p?a=\"SIGSECRET\"&b=c": dial tcp: refused`,
		"open the URL https://user:pa SECRETPASS@store.example/x: refused",
		"open https://h.example/p?a=b SECRETQUERY=c: refused",
		"fetching https%3A%2F%2Fstore.example%2Fx%3Fsig%3DSECRETENC",
		"Location: //store.example/x?sig=SECRETREL",
		`Get "https://h.example/p": failed to parse Location header "https://u:SECRETHEAD/ss@x.example/y?sig=1": parse "https://u:SECRETHEAD/ss@x.example/y?sig=1": invalid port ":SECRETHEAD" after host`,
	} {
		said := withoutSecrets(reason)
		if strings.Contains(said, "SECRET") {
			t.Errorf("%q holds a secret", said)
		}
	}
	if said := withoutSecrets(`Get "https://h.example/p?a=\"S\"": dial tcp: refused`); said != `Get "https://h.example/p": dial tcp: refused` {
		t.Errorf("a quoted URL is said by its host and path, the rest as it was: %q", said)
	}
}

func TestAURLThatDoesNotParseIsNotRepeated(t *testing.T) {
	_, err := http.NewRequest(http.MethodGet, "https://user:SECRETPA/SECRETSS@host.example/p", nil)
	if err == nil {
		t.Fatal("it parses")
	}
	for _, said := range []string{unnamed(err).Error(), withoutSecrets(spoken(unnamed(err)))} {
		if strings.Contains(said, "SECRET") {
			t.Errorf("%q repeats the password", said)
		}
	}
}

func TestAnErrorAnswerIsSaidByItsStatusAndCodesAndABoundedBodyWithoutCredentials(t *testing.T) {
	answer := func(status int, body string) error {
		request, _ := http.NewRequest(http.MethodGet, "https://registry.example/v2/app/blobs/sha256:ab?X-Amz-Signature=SECRETURL", nil)
		return transport.CheckError(&http.Response{
			StatusCode: status,
			Request:    request,
			Body:       io.NopCloser(strings.NewReader(body)),
		}, http.StatusOK)
	}
	echoed := "Authorization: Basic SECRETBASIC\n" +
		"WWW-Authenticate: Bearer SECRETBEARER\n" +
		"GET /v2/app/blobs/sha256:ab?X-Amz-Signature=SECRETPATH HTTP/1.1\n" +
		`{"url":"https:\/\/store.example\/x?sig=SECRETJSON","authorization":"SECRETFIELD"}` + "\n" +
		strings.Repeat("x", 1024) + "SECRETTAIL"
	said := withoutSecrets(spoken(fmt.Errorf("layer 0: %w", answer(http.StatusForbidden, echoed))))
	if strings.Contains(said, "SECRET") {
		t.Errorf("%q holds a secret", said)
	}
	if !strings.HasPrefix(said, "layer 0: GET https://registry.example/v2/app/blobs/sha256:ab: unexpected status code 403 Forbidden: ") {
		t.Errorf("the status line is said: %q", said)
	}
	if len(said) > bodyBound+200 {
		t.Errorf("the body is said only up to its bound: %d bytes", len(said))
	}
	coded := withoutSecrets(spoken(answer(http.StatusUnauthorized, `{"errors":[{"code":"UNAUTHORIZED","message":"authentication required","detail":"SECRETDETAIL"}]}`)))
	if coded != "GET https://registry.example/v2/app/blobs/sha256:ab: UNAUTHORIZED: authentication required" {
		t.Errorf("a coded answer is said by its code and message: %q", coded)
	}
}
