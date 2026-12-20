-- "Producción": email 255, activo smallint, no telefono / ultimo_acceso.
\i /seed/seed-portal-common.sql
CREATE TABLE usuarios (
  id serial PRIMARY KEY,
  nombre varchar(80) NOT NULL,
  email varchar(255) NOT NULL UNIQUE,
  rol_id int NOT NULL REFERENCES roles (id),
  activo smallint NOT NULL DEFAULT 1,
  creado_en timestamp NOT NULL DEFAULT now()
);
INSERT INTO usuarios (nombre, email, rol_id, activo, creado_en)
SELECT (ARRAY['Ana','Bruno','Carla','Diego','Elena','Facundo','Gabriela','Hernán','Inés','Julián','Lucía','Martín'])[1 + g % 12]
       || ' ' || (ARRAY['Pérez','Gómez','Ríos','Sosa','Acosta','Benítez','Molina','Ortiz','Silva','Torres'])[1 + (g * 7) % 10],
       'usuario' || g || '@ejemplo.com', CASE WHEN g % 25 = 0 THEN 1 WHEN g % 5 = 1 THEN 3 WHEN g % 3 = 0 THEN 4 WHEN g % 7 = 0 THEN 5 ELSE 2 END, CASE WHEN g % 9 = 0 THEN 0 ELSE 1 END,
       now() - (g || ' days')::interval
FROM generate_series(1, 140) g;
INSERT INTO sesiones (usuario_id, ip, inicio, duracion_s)
SELECT 1 + g % 140, ('190.15.' || (g % 250) || '.' || (1 + g % 250))::inet, now() - (g || ' minutes')::interval, 30 + (g * 17) % 3000
FROM generate_series(1, 400) g;
