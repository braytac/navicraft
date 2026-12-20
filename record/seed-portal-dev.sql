-- "localhost" (development): `usuarios` has a column more than production
-- (telefono, ultimo_acceso) and other types (email 120, activo boolean).
\i /seed/seed-portal-common.sql
CREATE TABLE usuarios (
  id serial PRIMARY KEY,
  nombre varchar(80) NOT NULL,
  email varchar(120) NOT NULL UNIQUE,
  rol_id int NOT NULL REFERENCES roles (id),
  activo boolean NOT NULL DEFAULT true,
  telefono varchar(20),
  ultimo_acceso timestamptz,
  creado_en timestamp NOT NULL DEFAULT now()
);
INSERT INTO usuarios (nombre, email, rol_id, activo, telefono, ultimo_acceso, creado_en)
SELECT (ARRAY['Ana','Bruno','Carla','Diego','Elena','Facundo','Gabriela','Hernán','Inés','Julián'])[1 + g % 10]
       || ' ' || (ARRAY['Pérez','Gómez','Ríos','Sosa','Acosta','Benítez','Molina','Ortiz'])[1 + (g * 3) % 8],
       'usuario' || g || '@dev.ejemplo.com', 1 + g % 5, g % 7 <> 0,
       CASE WHEN g % 3 = 0 THEN '+54 221 555-' || lpad((1000 + g)::text, 4, '0') END,
       now() - (g * 3 || ' hours')::interval, now() - (g * 2 || ' days')::interval
FROM generate_series(1, 24) g;
INSERT INTO sesiones (usuario_id, ip, inicio, duracion_s)
SELECT 1 + g % 24, ('10.0.0.' || (1 + g % 200))::inet, now() - (g || ' minutes')::interval, 30 + (g * 17) % 3000
FROM generate_series(1, 60) g;
