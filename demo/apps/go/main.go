package main

import (
	"io"
	"log"
	"net"
	"net/http"
	"os"
	"time"

	"github.com/go-chi/chi/v5"
)

func main() {
	file := os.NewFile(3, "aperture-listener")
	listener, err := net.FileListener(file)
	if err != nil {
		log.Fatal(err)
	}
	file.Close()
	router := chi.NewRouter()
	router.Get("/healthz", func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) })
	router.Get("/", func(w http.ResponseWriter, r *http.Request) { io.WriteString(w, "go\n") })
	router.Post("/echo", func(w http.ResponseWriter, r *http.Request) {
		// net/http normally drains unread HTTP/1 request data when the response starts.
		if err := http.NewResponseController(w).EnableFullDuplex(); err != nil {
			http.Error(w, "cannot stream request", http.StatusInternalServerError)
			return
		}
		w.Header().Set("X-Site", "go")
		w.Header().Set("X-Site-Host", r.Host)
		w.Header().Set("X-Site-Scheme", r.Header.Get("X-Forwarded-Proto"))
		w.Header().Set("X-Site-Client", r.Header.Get("X-Forwarded-For"))
		w.Header().Set("X-Site-Query", r.URL.RawQuery)
		w.Header().Set("Content-Type", "application/octet-stream")
		w.WriteHeader(http.StatusCreated)
		if _, err := io.Copy(w, r.Body); err != nil {
			log.Print(err)
		}
	})
	server := &http.Server{Handler: router, ReadHeaderTimeout: 3 * time.Second, ReadTimeout: 15 * time.Second, WriteTimeout: 15 * time.Second}
	log.Fatal(server.Serve(listener))
}
