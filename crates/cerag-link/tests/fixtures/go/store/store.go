package store

import (
	"fmt"
	m "example.com/shop/models"
)

type Store struct {
	users []*m.User  // @link models/user.go#User
}

func (s *Store) Add(name string) *m.User {
	u := m.NewUser(name)  // @link models/user.go#NewUser
	if !u.Valid() {  // @cand models/user.go#User.Valid
		fmt.Println("invalid")  // @none
	}
	s.users = append(s.users, u)
	s.count()  // @cand store/store.go#Store.count
	return u
}

func (s *Store) count() int { return len(s.users) }

func New() *Store { return &Store{} }  // @link store/store.go#Store
