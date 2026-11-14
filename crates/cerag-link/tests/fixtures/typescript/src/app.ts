import { makeUser, User } from './models';
import { formatName } from '@lib/format';
import * as models from 'models';
import { Button, theme } from '@acme/ui';
import express from 'express';

export class Admin extends User {
  save(): boolean {
    return super.save();  // @link src/models/index.ts#User.save
  }
}

export function main(): void {
  const u = makeUser(formatName(" a "));  // @link src/models/index.ts#makeUser, src/lib/format.ts#formatName
  u.save();  // @cand src/models/index.ts#User.save
  models.makeUser("b");  // @link src/models/index.ts#makeUser
  new Button().render();  // @link packages/ui/src/button.ts#Button
  theme();  // @link packages/ui/src/index.ts#theme
  express();  // @none
}
