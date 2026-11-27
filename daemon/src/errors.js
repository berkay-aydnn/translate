/** HTTP durum koduyla birlikte kullanıcıya gösterilebilecek hata. */
export class AppError extends Error {
  constructor(message, { status = 500, code = 'error', cause } = {}) {
    super(message, { cause });
    this.name = 'AppError';
    this.status = status;
    this.code = code;
  }
}

export const badRequest = (msg, code = 'bad_request') => new AppError(msg, { status: 400, code });
export const notFound = (msg, code = 'not_found') => new AppError(msg, { status: 404, code });
