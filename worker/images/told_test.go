package main

import (
	"strings"
	"testing"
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
