package main

import (
	"C"

	"errors"
	"fmt"
	"net/http"
	"regexp"
	"strconv"
	"strings"
	"unicode/utf8"

	"github.com/google/go-containerregistry/pkg/v1/remote/transport"
)

// told is a reason as Rust is given it: never a secret's value. Each URL in
// it is said without its user, query and fragment, which may carry a
// password or a signature (a registry's redirect to its storage, a
// presigned URL), whatever wrapped the error that named it, quoted or not,
// percent-encoded or escaped; a path's query is left out too, so is the
// value of an Authorization header and the word after Basic or Bearer; and a
// token server's answer that holds no token is not repeated, as it may hold
// another credential. What cannot be told apart is left out: leaving out
// more loses no secret.
func told(reason string) *C.char {
	return C.CString(withoutSecrets(reason))
}

// toldOf is err told as told tells it, a registry's error answer said by its
// status, codes and messages, and of its body only the first bodyBound
// bytes.
func toldOf(err error) *C.char {
	return told(spoken(err))
}

// bodyBound is how much of an error answer's body a reason says.
const bodyBound = 512

func spoken(err error) string {
	said := err.Error()
	var answer *transport.Error
	if errors.As(err, &answer) {
		said = strings.Replace(said, answer.Error(), answerSaid(answer), 1)
	}
	return said
}

func answerSaid(answer *transport.Error) string {
	var said strings.Builder
	if answer.Request != nil && answer.Request.URL != nil {
		said.WriteString(answer.Request.Method + " " + shown(answer.Request.URL.String()) + ": ")
	}
	switch len(answer.Errors) {
	case 0:
		status := fmt.Sprintf("unexpected status code %d %s", answer.StatusCode, http.StatusText(answer.StatusCode))
		said.WriteString(status)
		whole := answer.Error()
		if at := strings.Index(whole, status+": "); at >= 0 {
			said.WriteString(": " + bounded(whole[at+len(status)+2:]))
		}
	case 1:
		said.WriteString(diagnostic(answer.Errors[0]))
	default:
		var each []string
		for _, one := range answer.Errors {
			each = append(each, diagnostic(one))
		}
		said.WriteString("multiple errors returned: " + strings.Join(each, "; "))
	}
	return said.String()
}

// diagnostic is a registry's error by its code and message: its detail may
// be anything, and as long as the server likes.
func diagnostic(one transport.Diagnostic) string {
	return fmt.Sprintf("%s: %s", one.Code, bounded(one.Message))
}

func bounded(body string) string {
	if len(body) <= bodyBound {
		return body
	}
	end := bodyBound
	for end > 0 && !utf8.RuneStart(body[end]) {
		end--
	}
	return body[:end] + " (the rest left out)"
}

// noToken is how go-containerregistry begins a reason that repeats a token
// server's whole answer.
const noToken = "no token in bearer response:"

var (
	// unparsed is Go's error for a URL that does not parse, which repeats a
	// piece of it.
	unparsed = regexp.MustCompile(`parse ("(?:[^"\\]|\\.)*"): [^\n]*`)
	// authorization is the value of an Authorization header, as a header or
	// a field of JSON.
	authorization = regexp.MustCompile(`(?i)(authorization"?\s*[:=]\s*)[^\r\n]*`)
	// credential is the word after a scheme of HTTP authentication.
	credential = regexp.MustCompile(`\b(Basic|Bearer)( +)[^\s"',;]+`)
)

func withoutSecrets(reason string) string {
	if at := strings.Index(reason, noToken); at >= 0 {
		reason = reason[:at] + "the token server answered with no token"
	}
	reason = withoutQuotedURLs(reason)
	reason = unparsed.ReplaceAllString(reason, `parse $1: it does not parse as a URL`)
	reason = authorization.ReplaceAllString(reason, "${1}(left out)")
	reason = credential.ReplaceAllString(reason, "$1$2(left out)")
	lines := strings.Split(reason, "\n")
	for i, line := range lines {
		lines[i] = withoutQuery(withoutURLs(line))
	}
	return strings.Join(lines, "\n")
}

// withoutQuotedURLs says each URL that opens a Go-quoted string as shown
// says it, the string read to its closing quote, escaped quotes and all.
func withoutQuotedURLs(reason string) string {
	var out strings.Builder
	for {
		at := strings.IndexByte(reason, '"')
		if at < 0 {
			out.WriteString(reason)
			return out.String()
		}
		out.WriteString(reason[:at+1])
		reason = reason[at+1:]
		if start, _, _ := urlStart(reason); start != 0 {
			continue
		}
		end := 0
		for end < len(reason) && reason[end] != '"' {
			if reason[end] == '\\' {
				end++
			}
			end++
		}
		if end >= len(reason) {
			out.WriteString("the URL")
			return out.String()
		}
		raw, err := strconv.Unquote(`"` + reason[:end] + `"`)
		if err != nil {
			out.WriteString("the URL")
		} else {
			out.WriteString(strings.Trim(strconv.Quote(shown(raw)), `"`))
		}
		out.WriteByte('"')
		reason = reason[end+1:]
	}
}

// urlStart is where the first URL in line begins, where what follows its
// scheme's "//" begins, and whether shown can read it: a URL with a scheme,
// a scheme-relative one, or one percent-encoded or escaped for JSON, which
// is said as "the URL".
func urlStart(line string) (start, after int, plain bool) {
	start, after = -1, -1
	for _, sep := range []string{"://", "%3A%2F%2F", "%3a%2f%2f", `:\/\/`} {
		at := strings.Index(line, sep)
		if at < 0 || (start >= 0 && at >= start) {
			continue
		}
		from := at
		for from > 0 && schemeByte(line[from-1]) {
			from--
		}
		if from == at {
			continue
		}
		start, after, plain = from, at+len(sep), sep == "://"
	}
	for at := strings.Index(line, "//"); at >= 0; {
		if start >= 0 && at >= start {
			break
		}
		if (at == 0 || strings.IndexByte(" \t\"'=(<", line[at-1]) >= 0) && at+2 < len(line) && line[at+2] != '/' && line[at+2] != ' ' {
			start, after, plain = at, at+2, true
			break
		}
		next := strings.Index(line[at+2:], "//")
		if next < 0 {
			break
		}
		at += 2 + next
	}
	return start, after, plain
}

// withoutURLs says each URL of line as shown says it: from its first '?' or
// '#' to the end of the line is left out, whatever spaces it holds, and so
// is all up to the last '@' before Go's ": ", as a user's name and password
// may hold a space or a '/'.
func withoutURLs(line string) string {
	var out strings.Builder
	for {
		start, after, plain := urlStart(line)
		if start < 0 {
			out.WriteString(line)
			return out.String()
		}
		out.WriteString(line[:start])
		head, rest := line[start:after], line[after:]
		cut := false
		if at := strings.IndexAny(rest, "?#"); at >= 0 {
			rest, cut = rest[:at], true
		}
		upTo := len(rest)
		if at := strings.Index(rest, ": "); at >= 0 {
			upTo = at
		}
		if at := strings.LastIndexByte(rest[:upTo], '@'); at >= 0 {
			rest = rest[at+1:]
		}
		end := 0
		for end < len(rest) && !strings.ContainsRune(" \t\"'<>`", rune(rest[end])) {
			end++
		}
		if plain {
			out.WriteString(shown(head + rest[:end]))
		} else {
			out.WriteString("the URL")
		}
		if cut {
			return out.String()
		}
		line = rest[end:]
	}
}

// withoutQuery is line without the query of a path that names no scheme
// ("/v2/a/blobs/x?X-Amz-Signature=…"): from a '?' between two words' bytes
// to the end of the line.
func withoutQuery(line string) string {
	for at := 1; at+1 < len(line); at++ {
		if line[at] == '?' && !space(line[at-1]) && !space(line[at+1]) {
			return line[:at]
		}
	}
	return line
}

func space(b byte) bool {
	return b == ' ' || b == '\t' || b == '\r'
}

func schemeByte(b byte) bool {
	return b >= 'a' && b <= 'z' || b >= 'A' && b <= 'Z' || b >= '0' && b <= '9' || b == '+' || b == '-' || b == '.'
}
