import { Injectable } from "@angular/core";
import type { User } from "./user";

export interface Repository<T> {
  find(id: string): Promise<T>;
  save(item: T): void;
}

export type UserId = string;

export enum Role {
  Admin = "admin",
  Guest,
}

/** Manages users. */
@Injectable()
export class UserService implements Repository<User> {
  private cache = new Map<UserId, User>();

  constructor(private readonly http: Http) {}

  public async find(id: string): Promise<User> {
    const cached = this.cache.get(id);
    return cached ?? this.http.get(id);
  }

  protected save(item: User): void {
    this.cache.set(item.id, item);
  }
}

export function createService(http: Http): UserService {
  return new UserService(http);
}

namespace Internal {
  export const VERSION = 1;
}
