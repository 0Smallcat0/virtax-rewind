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

func TestAnErrorAnswerIsSaidByItsStatusAndCodesAloneNeverByTheServersText(t *testing.T) {
	answer := func(status int, body string) error {
		request, _ := http.NewRequest(http.MethodGet, "https://registry.example/v2/app/blobs/sha256:ab?X-Amz-Signature=SECRETURL", nil)
		return transport.CheckError(&http.Response{
			StatusCode: status,
			Request:    request,
			Body:       io.NopCloser(strings.NewReader(body)),
		}, http.StatusOK)
	}
	const at = "layer 0: GET https://registry.example/v2/app/blobs/sha256:ab: "
	for _, each := range []struct{ body, said string }{
		{"<Error><Code>SignatureDoesNotMatch</Code><Message>The request signature we calculated does not match</Message>" +
			"<SignatureProvided>SECRETSIG</SignatureProvided><StringToSign>AWS4-HMAC-SHA256\n20261227T000000Z</StringToSign>" +
			"<CanonicalRequest>GET\n/x\nX-Amz-Credential=SECRETCRED&amp;X-Amz-Signature=SECRETSIG</CanonicalRequest></Error>",
			"unexpected status code 403 Forbidden: SignatureDoesNotMatch"},
		{"<Error><Code>Access Denied SECRETXML</Code></Error>", "unexpected status code 403 Forbidden: " + notSaid},
		{"Authorization: AWS4-HMAC-SHA256 Credential=AKIASECRET/20261227/us-east-1/s3/aws4_request, Signature=SECRETSIG\n" +
			"X-Amz-Security-Token: SECRETTOKEN\nCookie: session=SECRETCOOKIE\n" +
			"bearer SECRETLOWER basic SECRETBASIC BEARER SECRETUPPER\n" +
			`{"token":"SECRETJSON","expires_in":300} "access_token":"SECRETACCESS","refresh_token":"SECRETREFRESH"` + "\n" +
			"access_token=SECRETFORM&expires_in=300 token=SECRETBARE", "unexpected status code 403 Forbidden"},
		{`{"errors":[{"code":"UNAUTHORIZED","message":"invalid credentials: bearer eyJSECRET","detail":"SECRETDETAIL"}]}`,
			"unexpected status code 403 Forbidden: UNAUTHORIZED"},
		{`{"errors":[{"code":"DENIED","message":"invalid token SECRETDENIED"},{"code":"bad code SECRETCODE","message":"x"}]}`,
			"unexpected status code 403 Forbidden: DENIED, " + notSaid},
	} {
		said := withoutSecrets(spoken(fmt.Errorf("layer 0: %w", answer(http.StatusForbidden, each.body))))
		if strings.Contains(said, "SECRET") {
			t.Errorf("%q holds a secret", said)
		}
		if said != at+each.said {
			t.Errorf("an error answer is said by its status and codes alone: %q", said)
		}
		if said := spoken(&reworded{answer(http.StatusForbidden, each.body)}); said != at[len("layer 0: "):]+each.said {
			t.Errorf("an error answer wrapped in other words is said alone: %q", said)
		}
	}
}

func TestGosOwnWordsHoldNoCredentialNorFragmentNorAWrongHost(t *testing.T) {
	for _, reason := range []string{
		"redirect to [//store.example/x#token=SECRETFRAG]",
		"asked with bearer SECRETLOWER and BASIC SECRETUPPER",
	} {
		if said := withoutSecrets(reason); strings.Contains(said, "SECRET") {
			t.Errorf("%q holds a secret", said)
		}
	}
	for raw, said := range map[string]string{
		"https://host.example/x?email=a@b.example":  "the URL",
		"https://host.example/npm/@scope/x":         "the URL",
		"https://user:123/SECRET@host.example/p":    "the URL",
		"https://user:pa/SECRET@host.example/p":     "https://host.example/p",
		"https://user:SECRET@host.example:5000/v2/": "https://host.example:5000/v2/",
	} {
		if got := shown(raw); got != said {
			t.Errorf("shown(%q) is %q, not %q", raw, got, said)
		}
	}
}

// reworded wraps an error in words other than its own.
type reworded struct{ err error }

func (r *reworded) Error() string { return "it failed: " + strings.ToUpper(r.err.Error()) }

func (r *reworded) Unwrap() error { return r.err }
