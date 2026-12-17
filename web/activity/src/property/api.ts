import { api } from '../api';
import type { TradeState } from '../trade/api';

/** Contrat de l'API des propriétés privées (`docs/activity/PROPERTY_SPEC.md`). */
export interface PlayerRef {
  user_id: string;
  name: string;
}

export interface Currency {
  id: string;
  name: string;
}

export interface PropertyView {
  id: string;
  name: string;
  place_id: string;
  place_name: string;
  owner: PlayerRef | null;
  /** Prix de vente par l'univers (à vendre seulement sans propriétaire : `for_sale`). */
  price: number | null;
  for_sale: boolean;
  mine: boolean;
  /** Propriétaire ou autorisé. */
  has_key: boolean;
  entry_secs: number;
  /** Autorisés : seulement pour le propriétaire. */
  authorized: PlayerRef[];
}

export interface PropertyState {
  /** Lieu où le joueur est arrêté. */
  place_id: string | null;
  currency: Currency | null;
  balance: number;
  /** Propriétés du lieu où il est. */
  here: PropertyView[];
  /** Ses propriétés, partout. */
  mine: PropertyView[];
  /** Propriété où il est. */
  inside: { property_id: string; name: string; mode: 'resident' | 'intruder' } | null;
  /** Présents dans la propriété (s'il y est résident). */
  occupants: { user_id: string; name: string; intruder: boolean }[];
  /** Son effraction en cours. */
  intrusion: { id: string; property_id: string; property_name: string; ends_at: number } | null;
  /** Effractions qu'il peut arrêter ; jamais l'intrus. */
  alerts: { id: string; property_id: string; property_name: string; ends_at: number; my_property: boolean }[];
  server_time: number;
}

export interface AdminProperty extends PropertyView {
  channel_id: string;
  authorized_count: number;
  occupants: number;
  intrusion: boolean;
}

export interface AdminPropertiesView {
  currency: Currency | null;
  properties: AdminProperty[];
  places: { id: string; name: string }[];
  server_time: number;
}

export interface PlaceChannel {
  id: string;
  name: string;
  central: boolean;
  taken: boolean;
}

/** Création : salon existant (`channel_id`) ou nouveau salon (`name`). */
export interface CreateBody {
  place_id: string;
  channel_id?: string;
  name?: string;
  price?: number;
  entry_secs?: number;
}

const id = encodeURIComponent;
const send = <T>(path: string, method: 'POST' | 'PUT' | 'DELETE', body?: unknown) =>
  api<T>(path, { method, ...(body === undefined ? {} : { body: JSON.stringify(body) }) });

export const propertyApi = {
  state: () => api<PropertyState>('/property'),
  ofPlace: (placeId: string) => api<{ currency: Currency | null; properties: PropertyView[] }>(`/property/place/${id(placeId)}`),
  players: () => api<{ players: PlayerRef[] }>('/property/players'),
  buy: (propertyId: string, expectedPrice: number | null) =>
    send<PropertyState>(`/property/${id(propertyId)}/buy`, 'POST', expectedPrice === null ? {} : { expected_price: expectedPrice }),
  setAuthorized: (propertyId: string, userIds: string[]) => send<PropertyState>(`/property/${id(propertyId)}/authorized`, 'PUT', { user_ids: userIds }),
  enter: (propertyId: string) => send<{ result: 'entered' | 'trespass'; state: PropertyState }>(`/property/${id(propertyId)}/enter`, 'POST'),
  intrude: (propertyId: string) => send<PropertyState>(`/property/${id(propertyId)}/intrude`, 'POST'),
  leave: () => send<PropertyState>('/property/leave', 'POST'),
  expel: (propertyId: string, userId: string) => send<PropertyState>(`/property/${id(propertyId)}/expel`, 'POST', { user_id: userId }),
  stop: (intrusionId: string) => send<{ result: string; intruder_name: string }>(`/property/intrusion/${id(intrusionId)}/stop`, 'POST'),
  ignore: (intrusionId: string) => send<PropertyState>(`/property/intrusion/${id(intrusionId)}/ignore`, 'POST'),
  abort: () => send<PropertyState>('/property/intrusion/abort', 'POST'),
  /** Propriétés offertes dans l'échange ouvert (annule les validations). */
  offer: (tradeId: string, propertyIds: string[], version: number) =>
    send<TradeState>(`/trade/${id(tradeId)}/properties`, 'PUT', { property_ids: propertyIds, version }),
  admin: () => api<AdminPropertiesView>('/admin/properties'),
  adminChannels: (placeId: string) => api<{ channels: PlaceChannel[] }>(`/admin/properties/channels/${id(placeId)}`),
  adminCreate: (body: CreateBody) => send<{ result: string; view: AdminPropertiesView }>('/admin/properties', 'POST', body),
  adminUpdate: (propertyId: string, body: { for_sale?: boolean; price?: number; entry_secs?: number }) =>
    send<{ result: string; view: AdminPropertiesView }>(`/admin/properties/${id(propertyId)}`, 'PUT', body),
  adminReclaim: (propertyId: string, price: number | null) =>
    send<{ result: string; view: AdminPropertiesView }>(`/admin/properties/${id(propertyId)}/reclaim`, 'POST', price === null ? {} : { price }),
  adminRemove: (propertyId: string) => send<{ result: string; view: AdminPropertiesView }>(`/admin/properties/${id(propertyId)}`, 'DELETE'),
};
