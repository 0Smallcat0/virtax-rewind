package main

import (
	"C"

	"strings"
)

// told is a reason as Rust is given it: never a secret's value. Each URL in
// it is said without its user, query and fragment, which may carry a
// password or a signature (a registry's redirect to its storage, a
// presigned URL), whatever wrapped the error that named it; and a token
// server's answer that holds no token is not repeated, as it may hold
// another credential.
func told(reason string) *C.char {
	return C.CString(withoutSecrets(reason))
}

// noToken is how go-containerregistry begins a reason that repeats a token
// server's whole answer.
const noToken = "no token in bearer response:"

func withoutSecrets(reason string) string {
	if at := strings.Index(reason, noToken); at >= 0 {
		reason = reason[:at] + "the token server answered with no token"
	}
	var out strings.Builder
	for {
		at := strings.Index(reason, "://")
		if at < 0 {
			out.WriteString(reason)
			return out.String()
		}
		start := at
		for start > 0 && schemeByte(reason[start-1]) {
			start--
		}
		end := at + len("://")
		for end < len(reason) && !strings.ContainsRune(" \t\n\"'<>`", rune(reason[end])) {
			end++
		}
		out.WriteString(reason[:start])
		if start == at {
			// No scheme before it: not a URL, said as it is.
			out.WriteString(reason[at:end])
		} else {
			out.WriteString(shown(reason[start:end]))
		}
		reason = reason[end:]
	}
}

func schemeByte(b byte) bool {
	return b >= 'a' && b <= 'z' || b >= 'A' && b <= 'Z' || b >= '0' && b <= '9' || b == '+' || b == '-' || b == '.'
}
