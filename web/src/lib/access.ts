import type { User } from '../types';

export function hasServiceIdentity(user: User) {
  return user.role !== 'admin' || user.has_service_identity === true;
}
