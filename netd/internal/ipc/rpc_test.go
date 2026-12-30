package ipc

import (
	"bytes"
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"reflect"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
)

func FuzzReadFrame(f *testing.F) {
	f.Add([]byte{})
	f.Add([]byte{0, 0, 0, 0})
	f.Add(binary.BigEndian.AppendUint32(nil, MaxFrameSize+1))
	for _, payload := range []string{
		`{"id":1,"method":"echo","params":"hello"}`,
		`{"id":1,"result":"hello"}`,
		`{"id":2,"error":{"code":"PermissionDenied","msg":"deny"}}`,
		`{"event":"evt","data":{"a":1}}`,
		`{`,
	} {
		f.Add(append(binary.BigEndian.AppendUint32(nil, uint32(len(payload))), payload...))
	}
	f.Fuzz(func(t *testing.T, data []byte) {
		first, err := readFrame(bytes.NewReader(data))
		if err != nil {
			return
		}
		var wire bytes.Buffer
		if err := writeFrame(&wire, first); err != nil {
			t.Fatal(err)
		}
		second, err := readFrame(&wire)
		if err != nil {
			t.Fatal(err)
		}
		if wire.Len() != 0 {
			t.Fatalf("frame left %d unread bytes", wire.Len())
		}
		for _, raw := range []*json.RawMessage{&first.Params, &first.Result, &first.Data} {
			if *raw != nil {
				*raw, err = json.Marshal(*raw)
				if err != nil {
					t.Fatal(err)
				}
			}
		}
		if !reflect.DeepEqual(first, second) {
			t.Fatalf("frame round trip: got %+v, want %+v", second, first)
		}
	})
}

type testServer struct {
	addr     string
	secret   [32]byte
	tokens   *Tokens
	ln       net.Listener
	cancel   context.CancelFunc
	serveErr chan error
}

func startTestServer(t *testing.T, onControl func(*Peer)) *testServer {
	t.Helper()
	return startTestServerTokens(t, onControl, NewTokens())
}

func startTestServerTokens(t *testing.T, onControl func(*Peer), tokens *Tokens) *testServer {
	t.Helper()
	ts := &testServer{
		tokens:   tokens,
		serveErr: make(chan error, 1),
	}
	for i := range ts.secret {
		ts.secret[i] = byte(i + 1)
	}
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	ts.ln = ln
	ts.addr = ln.Addr().String()
	ctx, cancel := context.WithCancel(context.Background())
	ts.cancel = cancel
	go func() {
		ts.serveErr <- Serve(ctx, ln, ts.secret, onControl, tokens)
		close(ts.serveErr)
	}()
	t.Cleanup(func() {
		cancel()
		ln.Close()
		select {
		case err := <-ts.serveErr:
			if err != nil && !errors.Is(err, context.Canceled) && !errors.Is(err, net.ErrClosed) {
				t.Errorf("serve exited with error: %v", err)
			}
		case <-time.After(3 * time.Second):
			t.Error("serve did not stop after its context was cancelled")
		}
	})
	return ts
}

func dialControl(t *testing.T, ts *testServer) *Peer {
	t.Helper()
	conn, err := net.Dial("tcp", ts.addr)
	if err != nil {
		t.Fatal(err)
	}
	p, err := DialControl(conn, ts.secret)
	if err != nil {
		t.Fatalf("DialControl: %v", err)
	}
	return p
}

func runEchoHandlers(p *Peer) {
	p.Handle("echo", func(ctx context.Context, params json.RawMessage) (any, error) {
		var s string
		if err := json.Unmarshal(params, &s); err != nil {
			return nil, &RPCError{Code: ErrcInvalidParams, Msg: err.Error()}
		}
		return s, nil
	})
	p.Handle("sum", func(ctx context.Context, params json.RawMessage) (any, error) {
		var v []int
		if err := json.Unmarshal(params, &v); err != nil {
			return nil, &RPCError{Code: ErrcInvalidParams, Msg: err.Error()}
		}
		return v[0] + v[1], nil
	})
	p.Handle("deny", func(ctx context.Context, params json.RawMessage) (any, error) {
		return nil, &RPCError{Code: ErrcPermissionDenied, Msg: "not allowed"}
	})
	p.Handle("boom", func(ctx context.Context, params json.RawMessage) (any, error) {
		return nil, errors.New("kaboom")
	})
}

func echoPeer(t *testing.T) *Peer {
	t.Helper()
	p := dialControl(t, startTestServer(t, runEchoHandlers))
	go p.Run(context.Background())
	t.Cleanup(func() { p.Close() })
	return p
}

func TestLoopbackRPC(t *testing.T) {
	p := echoPeer(t)
	ctx := context.Background()

	var s string
	if err := p.Call(ctx, "echo", "hello", &s); err != nil {
		t.Fatalf("echo: %v", err)
	}
	if s != "hello" {
		t.Fatalf("echo = %q, want %q", s, "hello")
	}

	var n int
	if err := p.Call(ctx, "sum", []int{20, 22}, &n); err != nil {
		t.Fatalf("sum: %v", err)
	}
	if n != 42 {
		t.Fatalf("sum = %d, want 42", n)
	}

	for _, tc := range []struct{ method, code string }{
		{"deny", ErrcPermissionDenied},
		{"boom", ErrcInternal},
		{"missing", ErrcMethodNotFound},
	} {
		err := p.Call(ctx, tc.method, nil, nil)
		if re, ok := err.(*RPCError); !ok || re.Code != tc.code {
			t.Fatalf("%s err = %#v, want %s", tc.method, err, tc.code)
		}
	}

	if err := p.Notify("evt", map[string]any{"a": 1}); err != nil {
		t.Fatalf("notify: %v", err)
	}
}

func checkConcurrentReplies(t *testing.T, p *Peer, method string, n int, message func(int) (string, string)) {
	t.Helper()
	var wg sync.WaitGroup
	for i := range n {
		wg.Go(func() {
			input, want := message(i)
			var got string
			if err := p.Call(context.Background(), method, input, &got); err != nil {
				t.Errorf("%s call %d: %v", method, i, err)
			} else if got != want {
				t.Errorf("%s call %d: got %q, want %q", method, i, got, want)
			}
		})
	}
	wg.Wait()
}

func TestConcurrentCalls(t *testing.T) {
	p := echoPeer(t)
	checkConcurrentReplies(t, p, "echo", 64, func(i int) (string, string) {
		if i%7 == 0 {
			if err := p.Notify("tick", i); err != nil {
				t.Error(err)
			}
		}
		msg := fmt.Sprintf("msg-%03d", i)
		return msg, msg
	})
}

func TestBidirectionalIDs(t *testing.T) {
	ts := startTestServer(t, func(p *Peer) {
		p.Handle("roundtrip", func(ctx context.Context, params json.RawMessage) (any, error) {
			var s string
			if err := json.Unmarshal(params, &s); err != nil {
				return nil, err
			}
			var reply string
			if err := p.Call(ctx, "client.echo", s, &reply); err != nil {
				return nil, err
			}
			return "server:" + reply, nil
		})
	})
	p := dialControl(t, ts)
	p.Handle("client.echo", func(ctx context.Context, params json.RawMessage) (any, error) {
		return params, nil
	})
	go p.Run(context.Background())
	defer p.Close()

	checkConcurrentReplies(t, p, "roundtrip", 12, func(i int) (string, string) {
		msg := fmt.Sprintf("ping-%d", i)
		return msg, "server:" + msg
	})
}

func TestLargeFrame(t *testing.T) {
	p := echoPeer(t)

	big := strings.Repeat("x", 4<<20)
	var got string
	if err := p.Call(context.Background(), "echo", big, &got); err != nil {
		t.Fatalf("echo big: %v", err)
	}
	if got != big {
		t.Fatalf("echo big: got %d bytes, want %d", len(got), len(big))
	}
}

func TestFragmentedAndCoalescedFrames(t *testing.T) {
	server, client := net.Pipe()
	p := NewPeer(server)
	runEchoHandlers(p)
	go p.Run(context.Background())
	t.Cleanup(func() {
		p.Close()
		client.Close()
	})
	if err := client.SetDeadline(time.Now().Add(5 * time.Second)); err != nil {
		t.Fatal(err)
	}

	replies := make(chan frame, 8)
	go func() {
		defer close(replies)
		for {
			f, err := readFrame(client)
			if err != nil {
				return
			}
			replies <- f
		}
	}()

	payload := func(id, size int) string {
		return strings.Repeat(string(rune('a'+id)), size)
	}
	request := func(id, size int) []byte {
		params, err := json.Marshal(payload(id, size))
		if err != nil {
			t.Fatal(err)
		}
		var wire bytes.Buffer
		if err := writeFrame(&wire, &frame{ID: uint64(id), Method: "echo", Params: params}); err != nil {
			t.Fatal(err)
		}
		return wire.Bytes()
	}
	send := func(chunk []byte) {
		t.Helper()
		if _, err := client.Write(chunk); err != nil {
			t.Fatal(err)
		}
	}
	expect := func(sizes map[int]int) {
		t.Helper()
		for range len(sizes) {
			f, ok := <-replies
			if !ok {
				t.Fatal("connection ended before every reply arrived")
			}
			size, known := sizes[int(f.ID)]
			var got string
			if err := json.Unmarshal(f.Result, &got); err != nil || !known || got != payload(int(f.ID), size) {
				t.Fatalf("reply %d: %d bytes, known %v, error %v", f.ID, len(got), known, err)
			}
			delete(sizes, int(f.ID))
		}
	}

	for _, b := range request(1, 8) {
		send([]byte{b})
	}
	expect(map[int]int{1: 8})

	split := request(4, 8)
	send(slices.Concat(request(2, 8), request(3, 8), split[:2]))
	expect(map[int]int{2: 8, 3: 8})

	send(slices.Concat(split[2:], request(5, 4000), request(6, 70<<10), request(7, 8)))
	expect(map[int]int{4: 8, 5: 4000, 6: 70 << 10, 7: 8})
}

type closeAfterRead struct {
	net.Conn
	close func()
}

func (c closeAfterRead) Read(b []byte) (int, error) {
	n, err := c.Conn.Read(b)
	c.close()
	return n, err
}

func TestBufferedRequestsDropAfterClose(t *testing.T) {
	server, client := net.Pipe()
	defer client.Close()
	var p *Peer
	p = NewPeer(closeAfterRead{server, func() { p.Close() }})
	called := make(chan struct{}, 2)
	p.Handle("stop", func(context.Context, json.RawMessage) (any, error) {
		called <- struct{}{}
		return nil, nil
	})
	var wire bytes.Buffer
	for id := range uint64(2) {
		if err := writeFrame(&wire, &frame{ID: id + 1, Method: "stop"}); err != nil {
			t.Fatal(err)
		}
	}
	go client.Write(wire.Bytes())
	p.Run(context.Background())
	select {
	case <-called:
		t.Fatal("a buffered request ran after the peer closed")
	case <-time.After(50 * time.Millisecond):
	}
}

func rawAuth(t *testing.T, addr string, header []byte) (net.Conn, error) {
	t.Helper()
	conn, err := net.Dial("tcp", addr)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := conn.Write(header); err != nil {
		conn.Close()
		t.Fatal(err)
	}
	if err := conn.SetReadDeadline(time.Now().Add(2 * time.Second)); err != nil {
		conn.Close()
		t.Fatal(err)
	}
	var ack [1]byte
	_, err = io.ReadFull(conn, ack[:])
	if err != nil {
		conn.Close()
		if timeout, ok := err.(net.Error); ok && timeout.Timeout() {
			t.Fatal("authentication timed out")
		}
		return nil, err
	}
	if ack[0] != ackByte {
		conn.Close()
		t.Fatalf("unexpected authentication byte %d", ack[0])
	}
	conn.SetReadDeadline(time.Time{})
	return conn, nil
}

func expectAuthRejection(t *testing.T, addr string, header []byte, why string) {
	t.Helper()
	if conn, err := rawAuth(t, addr, header); err == nil {
		conn.Close()
		t.Fatalf("%s: connection was accepted", why)
	}
}

func TestOversizeFrameRejected(t *testing.T) {
	ts := startTestServer(t, runEchoHandlers)
	conn, err := rawAuth(t, ts.addr, append([]byte{authControl}, ts.secret[:]...))
	if err != nil {
		t.Fatalf("control auth failed: %v", err)
	}
	defer conn.Close()

	var hdr [4]byte
	binary.BigEndian.PutUint32(hdr[:], uint32(MaxFrameSize+1))
	if _, err := conn.Write(hdr[:]); err != nil {
		t.Fatal(err)
	}
	if err := conn.SetReadDeadline(time.Now().Add(2 * time.Second)); err != nil {
		t.Fatal(err)
	}
	var b [1]byte
	if _, err := io.ReadFull(conn, b[:]); err == nil {
		t.Fatal("oversized frame was accepted")
	}
}

func TestCallCancellation(t *testing.T) {
	started := make(chan struct{})
	release := make(chan struct{})
	defer close(release)
	ts := startTestServer(t, func(p *Peer) {
		p.Handle("gate", func(ctx context.Context, params json.RawMessage) (any, error) {
			close(started)
			select {
			case <-release:
				return "ok", nil
			case <-ctx.Done():
				return nil, ctx.Err()
			}
		})
		runEchoHandlers(p)
	})
	p := dialControl(t, ts)
	go p.Run(context.Background())
	defer p.Close()

	ctx, cancel := context.WithTimeout(context.Background(), 200*time.Millisecond)
	defer cancel()
	if err := p.Call(ctx, "gate", nil, nil); err == nil {
		t.Fatal("expected canceled call to fail")
	}
	select {
	case <-started:
	case <-time.After(2 * time.Second):
		t.Fatal("handler never started")
	}

	var s string
	if err := p.Call(context.Background(), "echo", "still-alive", &s); err != nil {
		t.Fatalf("echo after cancel: %v", err)
	}
	if s != "still-alive" {
		t.Fatalf("got %q", s)
	}
}

func TestShutdownCancelsHandlersAndCalls(t *testing.T) {
	started := make(chan struct{})
	handlerDone := make(chan struct{})
	ts := startTestServer(t, func(p *Peer) {
		p.Handle("gate", func(ctx context.Context, params json.RawMessage) (any, error) {
			close(started)
			<-ctx.Done()
			close(handlerDone)
			return nil, ctx.Err()
		})
	})
	p := dialControl(t, ts)
	go p.Run(context.Background())

	callErr := make(chan error, 1)
	go func() { callErr <- p.Call(context.Background(), "gate", nil, nil) }()
	select {
	case <-started:
	case <-time.After(2 * time.Second):
		t.Fatal("handler never started")
	}

	ts.cancel()

	select {
	case <-handlerDone:
	case <-time.After(2 * time.Second):
		t.Fatal("handler context was not canceled")
	}
	select {
	case err := <-callErr:
		if err == nil {
			t.Fatal("call succeeded during shutdown")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("pending call did not return")
	}
	select {
	case <-p.Done():
	case <-time.After(2 * time.Second):
		t.Fatal("peer did not finish")
	}
}

func TestAuthRejection(t *testing.T) {
	ts := startTestServer(t, runEchoHandlers)

	wrong := ts.secret
	wrong[0] ^= 0xff
	expectAuthRejection(t, ts.addr, append([]byte{authControl}, wrong[:]...), "wrong secret")
	expectAuthRejection(t, ts.addr, []byte{0x7f}, "unknown auth mode")

	p := dialControl(t, ts)
	go p.Run(context.Background())
	defer p.Close()

	expectAuthRejection(t, ts.addr, append([]byte{authControl}, ts.secret[:]...), "second control session")

	var s string
	if err := p.Call(context.Background(), "echo", "ok", &s); err != nil {
		t.Fatalf("first session broken by rejected second: %v", err)
	}
}

func TestServeReturnsAfterControlSession(t *testing.T) {
	ts := startTestServer(t, nil)
	p := dialControl(t, ts)
	go p.Run(context.Background())
	p.Close()
	select {
	case err := <-ts.serveErr:
		if err != nil {
			t.Fatalf("serve error: %v", err)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("serve did not return after the control session ended")
	}
}

func TestServeCancelInterruptsIdleAccept(t *testing.T) {
	ts := startTestServerTokens(t, nil, nil)
	ts.cancel()
	select {
	case err := <-ts.serveErr:
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("serve error = %v, want context.Canceled", err)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("serve did not return after context cancellation")
	}

	if _, err := net.Dial("tcp", ts.addr); err == nil {
		t.Fatal("listener still accepting connections after cancel")
	}
}
