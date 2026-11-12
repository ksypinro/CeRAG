// Package server runs the HTTP API.
package server

import (
	"fmt"
	nethttp "net/http"
	. "strings"
)

// MaxBody is the largest accepted request.
const MaxBody = 1 << 20

var defaultAddr = ":8080"

// Handler serves requests.
type Handler interface {
	Serve(w nethttp.ResponseWriter, r *nethttp.Request)
}

// Server holds state.
type Server struct {
	Addr    string
	handler Handler
}

type ID = string

// New creates a server.
func New(addr string) *Server {
	s := &Server{Addr: addr}
	return s
}

// Start listens.
func (s *Server) Start() error {
	fmt.Println(ToUpper(s.Addr))
	return nethttp.ListenAndServe(s.Addr, nil)
}

func (s *Server) stop() {}
