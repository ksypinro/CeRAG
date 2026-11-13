import fs from "fs";
import { join, resolve as res } from "path";
import * as os from "os";
export { helper } from "./helper.js";
const lodash = require("lodash");

/** Default port. */
export const PORT = 8080;

/**
 * Loads a config file.
 */
function loadConfig(path) {
  const text = fs.readFileSync(join(path, "config.json"));
  return JSON.parse(text);
}

class Server extends EventEmitter {
  #secret = 1;
  constructor(port) {
    super();
    this.port = port;
  }
  start() {
    return listen(this.port);
  }
}

const handler = (req) => loadConfig(req.path);
