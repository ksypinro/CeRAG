import assert from "node:assert/strict";
import { test } from "node:test";
import { twice } from "./arithmetic.js";

test("twice", () => assert.equal(twice(40), 42));
