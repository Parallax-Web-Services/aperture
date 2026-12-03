// Local demo of the pinned Nucleus coordinator and Nebula transport.
// The generated issuer is trusted only by this ephemeral relay.
package main

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	"github.com/Parallax-Web-Services/nucleus/fabric"
	"github.com/Parallax-Web-Services/nucleus/inventory"
	"github.com/Parallax-Web-Services/nucleus/nebula"
	"github.com/Parallax-Web-Services/nucleus/positronic"
)

func source(owner, home, endpoint string, key ed25519.PrivateKey) nebula.CapabilitySource {
	return func(ctx context.Context, r nebula.CapabilityRequest) (nebula.Authorization, error) {
		var empty nebula.Authorization
		state, public, err := fabric.CloudIdentity(home)
		if err != nil {
			return empty, err
		}
		authority, err := fabric.Load(owner)
		if err != nil {
			return empty, err
		}
		if _, ok := authority.Members[state.NodeID]; !ok || state.FabricID != authority.FabricID ||
			r.FabricID != authority.FabricID || r.Service != "nucleus-fabric" {
			return empty, errors.New("fixture membership required")
		}
		if err := ctx.Err(); err != nil {
			return empty, err
		}
		var nonce [16]byte
		if _, err := rand.Read(nonce[:]); err != nil {
			return empty, err
		}
		now := time.Now().Unix()
		c := nebula.Capability{V: 1, Issuer: "https://positronic.app", Audience: "nebula-relay", TeamID: "1",
			NodeID: state.NodeID, PublicKey: base64.RawURLEncoding.EncodeToString(public), FabricID: r.FabricID,
			Service: r.Service, Mode: r.Mode, PeerID: r.PeerID, ConnectionID: r.ConnectionID, StreamID: r.StreamID,
			IssuedAt: now, ExpiresAt: now + 30, JTI: hex.EncodeToString(nonce[:])}
		raw, err := json.Marshal(c)
		if err != nil {
			return empty, err
		}
		signature := ed25519.Sign(key, append([]byte("nebula-capability-v1\n"), raw...))
		return nebula.Authorization{SchemaVersion: 1, RelayURL: endpoint, ExpiresAt: c.ExpiresAt,
			Capability: base64.RawURLEncoding.EncodeToString(raw) + "." + base64.RawURLEncoding.EncodeToString(signature)}, nil
	}
}

func run(ctx context.Context, ownerHome, memberHome string) error {
	owner, err := fabric.Load(ownerHome)
	if err != nil {
		return err
	}
	address, err := url.Parse(owner.Endpoint)
	if err != nil || address.Hostname() != "127.0.0.1" {
		return errors.New("demo requires a loopback coordinator")
	}
	public, key, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		return err
	}
	relay, err := nebula.NewRelay(nebula.RelayConfig{IssuerPublicKey: public})
	if err != nil {
		return err
	}
	gateway := httptest.NewTLSServer(relay)
	defer gateway.Close()
	defer relay.Close()
	endpoint := "wss" + strings.TrimPrefix(gateway.URL, "https") + nebula.Path
	client := func(home string) (*nebula.Client, error) {
		return nebula.NewClient(ctx, nebula.ClientConfig{Home: home, RelayURL: endpoint, HTTPClient: gateway.Client(), Authorize: source(ownerHome, home, endpoint, key)})
	}
	receiver, err := client(ownerHome)
	if err != nil {
		return err
	}
	defer receiver.Close()
	sender, err := client(memberHome)
	if err != nil {
		return err
	}
	defer sender.Close()
	relayListener, err := receiver.Listen(ctx)
	if err != nil {
		return err
	}
	defer relayListener.Close()
	direct, err := net.Listen("tcp4", address.Host)
	if err != nil {
		return err
	}
	defer direct.Close()
	var ownerMonitor, peerMonitor inventory.Monitor
	sample, err := ownerMonitor.Snapshot()
	if err != nil {
		return err
	}
	coordinator, err := positronic.New(ownerHome, sample, 10*time.Second)
	if err != nil {
		return err
	}
	tlsConfig, err := fabric.ServerTLS(ownerHome)
	if err != nil {
		return err
	}
	server := &http.Server{Handler: coordinator.Handler(), ReadHeaderTimeout: 3 * time.Second, ReadTimeout: 5 * time.Second, WriteTimeout: 5 * time.Second, IdleTimeout: 5 * time.Second, MaxHeaderBytes: 16384}
	server.SetKeepAlivesEnabled(false)
	defer server.Close()
	failures := make(chan error, 2)
	// The observer uses the local interface; the member has only the relay dialer.
	for _, listener := range []net.Listener{direct, relayListener} {
		go func(l net.Listener) { failures <- server.Serve(tls.NewListener(l, tlsConfig)) }(listener)
	}
	dial := func(ctx context.Context, network, target string) (net.Conn, error) {
		if network != "tcp" || target != address.Host {
			return nil, errors.New("unexpected fabric destination")
		}
		return sender.DialPeer(ctx, owner.NodeID)
	}
	ticker := time.NewTicker(time.Second)
	defer ticker.Stop()
	announced := false
	for {
		sample, err = ownerMonitor.Snapshot()
		if err != nil {
			return err
		}
		coordinator.UpdateLocal(sample)
		memberSample, err := peerMonitor.Snapshot()
		if err != nil {
			return err
		}
		_, exchangeErr := positronic.ExchangeWithDialer(memberHome, memberSample, dial)
		if exchangeErr == nil && !announced {
			fmt.Println("Member heartbeat accepted by Nucleus over the Nebula TLS relay")
			announced = true
		} else if exchangeErr != nil && !announced {
			return exchangeErr
		}
		select {
		case <-ctx.Done():
			return nil
		case err := <-failures:
			return err
		case <-ticker.C:
		}
	}
}

func main() {
	if len(os.Args) != 3 {
		log.Fatal("supply the demo owner and member state directories")
	}
	ctx, cancel := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer cancel()
	if err := run(ctx, os.Args[1], os.Args[2]); err != nil {
		log.Fatal(err)
	}
}
