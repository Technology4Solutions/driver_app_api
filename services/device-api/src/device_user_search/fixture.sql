CREATE TABLE users(user_id BIGINT PRIMARY KEY,first_name VARCHAR(100),first_last_name VARCHAR(100),document_id VARCHAR(100),business_id BIGINT,business_master_id BIGINT,user_type_id INT,status_id INT,birthdate DATE,email VARCHAR(100));
INSERT INTO users VALUES
(1,'Zoe','Smith','ST1',500,1,4,1,'1980-01-01','zoe@example.test'),
(2,'Amy','Smith','ST2',468,1,2,1,NULL,'amy@example.test'),
(3,'Bob','Smith','ST3',600,1,3,1,NULL,NULL),
(4,'Ada','Smith','ST4',468,1,2,0,NULL,NULL),
(5,'Amy','Adams','ZZ5',500,1,5,1,NULL,NULL),
(6,'Deep','Child','ZZ6',700,1,4,1,NULL,NULL),
(7,'Other','Master','ZZ7',468,2,4,1,NULL,NULL),
(8,NULL,'Missing','ID8',468,1,4,1,NULL,NULL),
(9,'Missing','Relations','ID9',999,1,99,1,NULL,NULL);
CREATE TABLE business_relationship(business_id_owner BIGINT,business_id_worker BIGINT);
INSERT INTO business_relationship VALUES(500,468),(468,700),(500,468);
CREATE TABLE business(business_id BIGINT PRIMARY KEY,business_name VARCHAR(100),status_id INT);
INSERT INTO business VALUES(500,'County',1),(468,'School',0),(600,'Other',1),(700,'Deep child',1);
CREATE TABLE user_type(user_type_id INT PRIMARY KEY,user_type_name VARCHAR(100));
INSERT INTO user_type VALUES(2,'Student'),(3,'Guardian'),(4,'Driver'),(5,'Admin');
