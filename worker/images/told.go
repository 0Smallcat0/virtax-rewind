package main

import (
	"C"

	"errors"
	"fmt"
	"net/http"
	"regexp"
	"strconv"
	"strings"

	"github.com/google/go-containerregistry/pkg/v1/remote/transport"
)

// told is a reason as Rust is given it: never a secret's value. Each URL in
// it is said without its user, query and fragment, which may carry a
// password or a signature (a registry's redirect to its storage, a
// presigned URL), whatever wrapped the error that named it, quoted or not,
// percent-encoded or escaped; a path's query and fragment are left out too,
// so is the value of an Authorization header and the word after Basic or
// Bearer, however written; and a token server's answer that holds no token
// is not repeated, as it may hold another credential. What cannot be told
// apart is left out: leaving out more loses no secret.
func told(reason string) *C.char {
	return C.CString(withoutSecrets(reason))
}

// toldOf is err told as told tells it, a server's error answer said only
// by what this side knows of it: no text the server sent is repeated.
func toldOf(err error) *C.char {
	return told(spoken(err))
}

func spoken(err error) string {
	said := err.Error()
	var answer *transport.Error
	if errors.As(err, &answer) {
		whole := answer.Error()
		if !strings.Contains(said, whole) {
			// Wrapped in words other than its own: said alone.
			return answerSaid(answer)
		}
		said = strings.Replace(said, whole, answerSaid(answer), 1)
	}
	return said
}

var (
	// registryCode is the shape of a registry's error code that is said.
	registryCode = regexp.MustCompile(`^[A-Z][A-Z0-9_]{0,63}$`)
	// storageCode is the shape of an XML error's code (S3, GCS) that is said.
	storageCode = regexp.MustCompile(`^[A-Za-z][A-Za-z0-9.]{0,63}$`)
	// xmlCode is an XML error's code.
	xmlCode = regexp.MustCompile(`<Code>([^<]*)</Code>`)
)

// notSaid stands for an error code of another shape.
const notSaid = "an error code not said"

// answerSaid is a server's error answer by its method, its URL as shown, its
// status as Go words it, and the codes of its errors: a registry's, or an
// XML error's <Code>, each only of the shape such a code has. Nothing else
// of the body, nor any message or detail, is said.
func answerSaid(answer *transport.Error) string {
	var said strings.Builder
	if answer.Request != nil && answer.Request.URL != nil {
		said.WriteString(answer.Request.Method + " " + shown(answer.Request.URL.String()) + ": ")
	}
	said.WriteString(statusSaid(answer.StatusCode))
	var codes []string
	for _, one := range answer.Errors {
		codes = append(codes, codeSaid(registryCode, string(one.Code)))
	}
	if len(codes) == 0 {
		if found := xmlCode.FindStringSubmatch(answer.Error()); found != nil {
			codes = append(codes, codeSaid(storageCode, found[1]))
		}
	}
	if len(codes) > 0 {
		said.WriteString(": " + strings.Join(codes, ", "))
	}
	return said.String()
}

func codeSaid(shape *regexp.Regexp, code string) string {
	if shape.MatchString(code) {
		return code
	}
	return notSaid
}

// statusSaid is a status by its number and Go's words for it, never the
// server's reason phrase.
func statusSaid(code int) string {
	return fmt.Sprintf("unexpected status code %d %s", code, http.StatusText(code))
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
	credential = regexp.MustCompile(`(?i)\b(Basic|Bearer)( +)[^\s"',;]+`)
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

// withoutQuery is line without the query or fragment of a path that names
// no scheme ("/v2/a/blobs/x?X-Amz-Signature=…", "[//store.example/x#…]"):
// from a '?' or '#' between two words' bytes to the end of the line.
func withoutQuery(line string) string {
	for at := 1; at+1 < len(line); at++ {
		if (line[at] == '?' || line[at] == '#') && !space(line[at-1]) && !space(line[at+1]) {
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
