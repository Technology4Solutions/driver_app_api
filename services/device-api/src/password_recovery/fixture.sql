CREATE TABLE users(user_id BIGINT PRIMARY KEY,user_type_id INT,email VARCHAR(100),status_id INT,first_name TEXT,first_last_name TEXT);
INSERT INTO users VALUES(1,4,'active@example.test',1,'Jane','Smith'),(2,4,'inactive@example.test',0,'Inactive','User'),(3,2,'student@example.test',1,'Student','User'),(4,5,'nologin@example.test',1,'No','Login'),(5,3,'guardian@example.test',1,'Parent','Test'),(6,1,'admin@example.test',1,'Admin','Test'),(7,8,'data@example.test',1,'Data','Test');
CREATE TABLE user_access_data(user_access_data_id BIGINT AUTO_INCREMENT PRIMARY KEY,user_id BIGINT,access_type_id INT,status_id INT,user_login_name VARCHAR(100));
INSERT INTO user_access_data(user_id,access_type_id,status_id,user_login_name) VALUES(1,1,0,'login-name'),(5,1,1,'parent'),(6,1,1,'admin'),(7,1,1,'data');
CREATE TABLE security_tokens(security_tokens_id BIGINT AUTO_INCREMENT PRIMARY KEY,user_id BIGINT,token VARCHAR(100),status_id INT,create_date DATETIME DEFAULT CURRENT_TIMESTAMP);
INSERT INTO security_tokens(user_id,token,status_id,create_date) VALUES(9,'OLD_TOKEN',1,'2000-01-01');
