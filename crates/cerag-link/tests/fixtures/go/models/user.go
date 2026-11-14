package models

type User struct {
	Name string
}

func NewUser(name string) *User {
	return &User{Name: name}  // @link models/user.go#User
}

func (u *User) Valid() bool {
	return validName(u.Name)  // @link models/names.go#validName
}
