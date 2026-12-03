// Fixed synthetic responder for the two-site isolation and load-balancing demo.
package main

import (
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"os"
	"strings"
	"syscall"
	"time"
)

func main() {
	if len(os.Args) != 2 {
		log.Fatal("supply the sibling fixture path")
	}
	if err := syscall.Setrlimit(syscall.RLIMIT_NOFILE, &syscall.Rlimit{Cur: 64, Max: 64}); err != nil {
		log.Fatal(err)
	}
	identity, err := os.ReadFile("/release/site")
	if err != nil {
		log.Fatal(err)
	}
	site := strings.TrimSpace(string(identity))
	if _, err = os.ReadFile(os.Args[1]); !errors.Is(err, os.ErrNotExist) {
		log.Fatal("sibling release visible or unexpected read error")
	}
	if f, err := os.OpenFile("/release/site", os.O_WRONLY, 0); !errors.Is(err, syscall.EROFS) {
		if f != nil {
			f.Close()
		}
		log.Fatal("release mount must be read-only")
	}
	if err = os.WriteFile("/scratch/started", identity, 0600); err != nil {
		log.Fatal(err)
	}
	listener, err := net.FileListener(os.Stdin)
	if err != nil {
		log.Fatal(err)
	}
	os.Stdin.Close()
	defer listener.Close()
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/healthz" {
			w.WriteHeader(http.StatusNoContent)
			return
		}
		w.Header().Set("Content-Type", "text/plain")
		if r.URL.Path == "/slow" {
			fmt.Fprintln(w, site)
			w.(http.Flusher).Flush()
			select {
			case <-time.After(2 * time.Second):
			case <-r.Context().Done():
				return
			}
			fmt.Fprintln(w, "done")
		} else if r.Method == http.MethodPost {
			_, _ = io.Copy(w, http.MaxBytesReader(w, r.Body, 1<<20))
		} else {
			fmt.Fprintln(w, site)
		}
	})
	server := http.Server{Handler: handler, ReadHeaderTimeout: 3 * time.Second, ReadTimeout: 10 * time.Second, WriteTimeout: 10 * time.Second, MaxHeaderBytes: 32768}
	log.Fatal(server.Serve(listener))
}
