package main

import "example.com/shop/store"

func main() {
	s := store.New()  // @link store/store.go#New
	s.Add("a")  // @cand store/store.go#Store.Add
	run()  // @link cmd/run.go#run
}
