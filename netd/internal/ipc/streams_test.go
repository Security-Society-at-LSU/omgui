package ipc

import (
	"bytes"
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"io"
	"net"
	"testing"
	"testing/synctest"
	"time"
)

func rawDataConn(t *testing.T, addr string, token [16]byte) net.Conn {
	t.Helper()
	conn, err := rawAuth(t, addr, append([]byte{authData}, token[:]...))
	if err != nil {
		t.Fatalf("data auth failed: %v", err)
	}
	return conn
}

func expectRejected(t *testing.T, addr string, token [16]byte, why string) {
	t.Helper()
	expectAuthRejection(t, addr, append([]byte{authData}, token[:]...), why)
}

func registerToken(t *testing.T, tokens *Tokens, ctx context.Context) ([16]byte, <-chan net.Conn) {
	t.Helper()
	token, ch, err := tokens.Register(ctx)
	if err != nil {
		t.Fatal(err)
	}
	return token, ch
}

func expectClosed(t *testing.T, ch <-chan net.Conn, why string) {
	t.Helper()
	select {
	case conn, ok := <-ch:
		if ok {
			if conn != nil {
				conn.Close()
			}
			t.Fatalf("connection delivered after %s", why)
		}
	case <-time.After(2 * time.Second):
		t.Fatalf("registration channel did not close on %s", why)
	}
}

func expectNoRegistrations(t *testing.T, tokens *Tokens) {
	t.Helper()
	tokens.mu.Lock()
	defer tokens.mu.Unlock()
	if len(tokens.regs) != 0 {
		t.Fatalf("leftover registrations: %d", len(tokens.regs))
	}
}

func TestTokenSingleUse(t *testing.T) {
	ts := startTestServer(t, nil)
	token, ch := registerToken(t, ts.tokens, context.Background())

	c1 := rawDataConn(t, ts.addr, token)
	defer c1.Close()

	expectRejected(t, ts.addr, token, "reused token")

	select {
	case sc := <-ch:
		sc.Close()
	case <-time.After(2 * time.Second):
		t.Fatal("token connection was not delivered")
	}

	select {
	case sc := <-ch:
		sc.Close()
		t.Fatal("received a second delivery for a single-use token")
	case <-time.After(150 * time.Millisecond):
	}
}

func TestTokenExpiryDeterministic(t *testing.T) {
	tokens := newTokens(40 * time.Millisecond)
	ts := startTestServerTokens(t, nil, tokens)

	token, ch := registerToken(t, tokens, context.Background())
	expectClosed(t, ch, "expiry")
	expectRejected(t, ts.addr, token, "expired token")
	expectNoRegistrations(t, tokens)
}

func TestDefaultTokensExpireWithinTenSeconds(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		tokens := NewTokens()
		_, ch, err := tokens.Register(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		time.Sleep(10*time.Second + time.Millisecond)
		synctest.Wait()
		select {
		case _, open := <-ch:
			if open {
				t.Fatal("an expired token delivered a connection")
			}
		default:
			t.Fatal("a default token outlived ten seconds")
		}
	})
}

func TestTokenCancel(t *testing.T) {
	ts := startTestServer(t, nil)
	ctx, cancel := context.WithCancel(context.Background())
	token, ch := registerToken(t, ts.tokens, ctx)
	cancel()
	expectClosed(t, ch, "cancellation")
	expectRejected(t, ts.addr, token, "canceled token")
	expectNoRegistrations(t, ts.tokens)
}

func TestTokensClose(t *testing.T) {
	tokens := NewTokens()
	ts := startTestServerTokens(t, nil, tokens)

	const n = 8
	chans := make([]<-chan net.Conn, 0, n)
	var first [16]byte
	for i := range n {
		token, ch := registerToken(t, tokens, context.Background())
		if i == 0 {
			first = token
		}
		chans = append(chans, ch)
	}

	tokens.Close()

	for i, ch := range chans {
		expectClosed(t, ch, fmt.Sprintf("shutdown of channel %d", i))
	}

	expectRejected(t, ts.addr, first, "closed registry token")

	if _, _, err := tokens.Register(context.Background()); err == nil {
		t.Fatal("Register succeeded after Close")
	}

	expectNoRegistrations(t, tokens)
}

func TestTokenUniqueness(t *testing.T) {
	tokens := NewTokens()
	seen := make(map[[16]byte]bool)
	for range 32 {
		token, _ := registerToken(t, tokens, context.Background())
		if seen[token] {
			t.Fatalf("duplicate token %x", token)
		}
		seen[token] = true
		var zero [16]byte
		if token == zero {
			t.Fatal("zero token issued")
		}
	}
	tokens.Close()
}

func TestStreamByteData(t *testing.T) {
	ts := startTestServer(t, nil)
	token, ch := registerToken(t, ts.tokens, context.Background())

	conn := rawDataConn(t, ts.addr, token)
	defer conn.Close()

	var serverConn net.Conn
	select {
	case serverConn = <-ch:
	case <-time.After(2 * time.Second):
		t.Fatal("token connection was not delivered")
	}
	defer serverConn.Close()

	payload := make([]byte, 256*1024)
	if _, err := rand.Read(payload); err != nil {
		t.Fatal(err)
	}
	for i := 0; i < 4096; i++ {
		payload[i] = 0
	}
	for i := 4096; i < 8192; i++ {
		payload[i] = 0xff
	}

	if _, err := conn.Write(payload); err != nil {
		t.Fatal(err)
	}
	got := make([]byte, len(payload))
	if _, err := io.ReadFull(serverConn, got); err != nil {
		t.Fatalf("read payload: %v", err)
	}
	if !bytes.Equal(got, payload) {
		t.Fatal("payload mismatch client -> server")
	}

	reply := append([]byte("pong"), 0, 0xff, 0)
	if _, err := serverConn.Write(reply); err != nil {
		t.Fatal(err)
	}
	gotReply := make([]byte, len(reply))
	if _, err := io.ReadFull(conn, gotReply); err != nil {
		t.Fatalf("read reply: %v", err)
	}
	if !bytes.Equal(gotReply, reply) {
		t.Fatalf("reply mismatch server -> client: %v", fmt.Sprint(gotReply))
	}
}

func TestTokensBoundAndRelease(t *testing.T) {
	tokens := newTokensWithLimit(time.Second, 2)
	defer tokens.Close()
	ts := startTestServerTokens(t, nil, tokens)

	tok1, ch1 := registerToken(t, tokens, context.Background())
	tok2, ch2 := registerToken(t, tokens, context.Background())
	if _, _, err := tokens.Register(context.Background()); !errors.Is(err, ErrTokensFull) {
		t.Fatalf("3rd Register err = %v, want ErrTokensFull", err)
	}

	if !tokens.Cancel(tok1) {
		t.Fatal("Cancel(tok1) = false, want true")
	}
	if _, ok := <-ch1; ok {
		t.Fatal("cancelled token channel remained open")
	}

	registerToken(t, tokens, context.Background())
	if _, _, err := tokens.Register(context.Background()); !errors.Is(err, ErrTokensFull) {
		t.Fatalf("Register at cap after Cancel err = %v, want ErrTokensFull", err)
	}

	c := rawDataConn(t, ts.addr, tok2)
	c.Close()
	select {
	case sc := <-ch2:
		sc.Close()
	case <-time.After(2 * time.Second):
		t.Fatal("consumed token connection not delivered")
	}

	registerToken(t, tokens, context.Background())
}

func TestTokenAckFailureClosesWaiter(t *testing.T) {
	tokens := NewTokens()
	defer tokens.Close()

	tok, ch := registerToken(t, tokens, context.Background())

	client, server := net.Pipe()
	_ = client.Close()
	tokens.acceptData(server, tok[:])

	expectClosed(t, ch, "ack failure")
	expectNoRegistrations(t, tokens)
}
