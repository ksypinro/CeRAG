export interface Entity { id: string; }
export class User implements Entity {
  id = "";
  validate(): boolean { return this.id.length > 0; }
  save(): boolean { return this.validate(); }  // @link src/models/index.ts#User.validate
}
export function makeUser(id: string): User {
  const u = new User();  // @link src/models/index.ts#User
  u.id = id;
  return u;
}
