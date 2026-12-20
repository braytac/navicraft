-- Invented sample data for the animated pictures (record/record.sh), PostgreSQL.
-- Shared part: the tables that are equal in "localhost" and "Producción".
CREATE TABLE roles (
  id serial PRIMARY KEY,
  nombre varchar(30) NOT NULL UNIQUE,
  descripcion text
);
INSERT INTO roles (nombre, descripcion) VALUES
  ('administrador', 'Acceso total al portal'),
  ('editor', 'Publica y modifica contenidos'),
  ('soporte', 'Atiende consultas de clientes'),
  ('analista', 'Solo lectura de reportes'),
  ('invitado', 'Acceso temporal');

CREATE TABLE sesiones (
  id bigserial PRIMARY KEY,
  usuario_id int NOT NULL,
  ip inet NOT NULL,
  inicio timestamp NOT NULL DEFAULT now(),
  duracion_s int NOT NULL DEFAULT 0
);

CREATE TABLE productos (
  id serial PRIMARY KEY,
  sku varchar(20) NOT NULL UNIQUE,
  nombre varchar(80) NOT NULL,
  precio numeric(10,2) NOT NULL,
  stock int NOT NULL DEFAULT 0
);
INSERT INTO productos (sku, nombre, precio, stock)
SELECT 'SKU-' || lpad(g::text, 4, '0'), 'Producto ' || lpad(g::text, 3, '0'),
       round((150 + (g * 97) % 9000)::numeric, 2), (g * 13) % 250
FROM generate_series(1, 80) g;

CREATE TABLE auditoria (
  id bigserial PRIMARY KEY,
  momento timestamp NOT NULL DEFAULT now(),
  usuario text NOT NULL,
  accion text NOT NULL
);
INSERT INTO auditoria (momento, usuario, accion)
SELECT now() - (g || ' minutes')::interval,
       (ARRAY['ana','bruno','carla','diego','elena'])[1 + g % 5],
       (ARRAY['login','logout','editar perfil','exportar reporte','cambiar clave'])[1 + g % 5]
FROM generate_series(1, 200) g;
